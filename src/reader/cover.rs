//! Asynchronous EPUB cover cache and directory thumbnail components.
//! Extraction and image probing run strictly on GPUI's background executor so
//! folder grids and sidebar trees never stall the UI thread.

use crate::app::Workspace;
use crate::design::{self, color, shadow};
use crate::theme::{self, Theme};
use fdl_core::vfs::{self, PathExt as _};
use gpui::*;
use quiet_reader::CoverImage;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use web_time::Instant;

/// Maximum number of book cover states kept warm in memory.
pub const COVER_CACHE_CAPACITY: usize = 128;
/// How often disk metadata (`mtime` + `size`) is re-checked for a path.
const STAMP_TTL: Duration = Duration::from_secs(2);
/// Downscale oversized raster covers past this long edge to bound GPU texture RAM.
const MAX_COVER_EDGE: u32 = 768;
const TARGET_COVER_EDGE: u32 = 640;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CoverKey {
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
    pub size: u64,
}

#[derive(Clone)]
pub struct CoverAsset {
    pub image: Arc<Image>,
    /// Natural width / height aspect ratio when known, clamped to sensible cover bounds.
    pub aspect: Option<f32>,
}

pub enum CoverState {
    Loading,
    Ready(CoverAsset),
    Missing,
}

pub enum CoverLookup {
    Hit(CoverAsset),
    Loading,
    Missing,
    StartLoad,
}

/// Bounded LRU state machine keyed by file path and validated against `(mtime, size)`.
pub struct BookCoverCache {
    capacity: usize,
    order: VecDeque<PathBuf>,
    entries: HashMap<PathBuf, (CoverKey, CoverState)>,
}

impl Default for BookCoverCache {
    fn default() -> Self {
        Self::new(COVER_CACHE_CAPACITY)
    }
}

impl BookCoverCache {
    pub fn new(capacity: usize) -> Self {
        Self { capacity: capacity.max(1), order: VecDeque::new(), entries: HashMap::new() }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn touch(&mut self, path: &Path) {
        if let Some(pos) = self.order.iter().position(|p| p == path) {
            self.order.remove(pos);
        }
        self.order.push_back(path.to_path_buf());
    }

    fn evict_if_needed(&mut self, incoming: &Path) {
        if self.entries.contains_key(incoming) || self.entries.len() < self.capacity { return; }
        let victim = self.order.iter().position(|p| !matches!(self.entries.get(p), Some((_, CoverState::Loading))))
            .or(if self.order.is_empty() { None } else { Some(0) });
        if let Some(idx) = victim && let Some(path) = self.order.remove(idx) {
            self.entries.remove(&path);
        }
    }

    /// Look up `key`; transitions fresh or invalidated keys into `Loading` and returns `StartLoad`.
    pub fn request(&mut self, key: CoverKey) -> CoverLookup {
        if let Some((stored_key, state)) = self.entries.get(&key.path) && stored_key == &key {
            let result = match state {
                CoverState::Ready(asset) => CoverLookup::Hit(asset.clone()),
                CoverState::Loading => CoverLookup::Loading,
                CoverState::Missing => CoverLookup::Missing,
            };
            self.touch(&key.path);
            return result;
        }
        self.evict_if_needed(&key.path);
        let path = key.path.clone();
        self.entries.insert(path.clone(), (key, CoverState::Loading));
        self.touch(&path);
        CoverLookup::StartLoad
    }

    /// Read-only cache lookup for render paths that cannot spawn directly; returns
    /// `(cached_asset, needs_background_load)`.
    pub fn peek(&mut self, key: &CoverKey) -> (Option<CoverAsset>, bool) {
        if let Some((stored_key, state)) = self.entries.get(&key.path) && stored_key == key {
            let out = match state {
                CoverState::Ready(asset) => (Some(asset.clone()), false),
                CoverState::Loading | CoverState::Missing => (None, false),
            };
            self.touch(&key.path);
            return out;
        }
        (None, true)
    }

    /// Commit a background load result if `key` is still the active entry for `key.path`.
    pub fn finish(&mut self, key: &CoverKey, asset: Option<CoverAsset>) -> bool {
        let Some((stored_key, state)) = self.entries.get_mut(&key.path) else { return false };
        if stored_key != key { return false; }
        *state = match asset {
            Some(asset) => CoverState::Ready(asset),
            None => CoverState::Missing,
        };
        self.touch(&key.path);
        true
    }
}

/// Detect GPUI [`ImageFormat`] prioritizing file magic bytes over the declared MIME type.
pub fn detect_image_format(bytes: &[u8], media_type: &str) -> Option<ImageFormat> {
    if bytes.is_empty() { return None; }
    if let Some(sniffed) = quiet_reader::sniff_image_media_type(bytes)
        && let Some(fmt) = mime_to_image_format(sniffed)
    {
        return Some(fmt);
    }
    mime_to_image_format(media_type)
}

fn mime_to_image_format(media_type: &str) -> Option<ImageFormat> {
    let base = media_type.split(';').next().unwrap_or(media_type).trim().to_ascii_lowercase();
    match base.as_str() {
        "image/png" => Some(ImageFormat::Png),
        "image/jpeg" | "image/jpg" | "image/pjpeg" => Some(ImageFormat::Jpeg),
        "image/webp" => Some(ImageFormat::Webp),
        "image/gif" => Some(ImageFormat::Gif),
        "image/svg+xml" => Some(ImageFormat::Svg),
        "image/bmp" | "image/x-ms-bmp" => Some(ImageFormat::Bmp),
        "image/tiff" | "image/tif" => Some(ImageFormat::Tiff),
        "image/x-icon" | "image/vnd.microsoft.icon" => Some(ImageFormat::Ico),
        _ => None,
    }
}

fn to_crate_image_format(format: ImageFormat) -> Option<image::ImageFormat> {
    match format {
        ImageFormat::Png => Some(image::ImageFormat::Png),
        ImageFormat::Jpeg => Some(image::ImageFormat::Jpeg),
        ImageFormat::Webp => Some(image::ImageFormat::WebP),
        ImageFormat::Gif => Some(image::ImageFormat::Gif),
        ImageFormat::Bmp => Some(image::ImageFormat::Bmp),
        ImageFormat::Tiff => Some(image::ImageFormat::Tiff),
        ImageFormat::Ico => Some(image::ImageFormat::Ico),
        ImageFormat::Svg | ImageFormat::Pnm => None,
    }
}

fn decode_cover_image(cover: CoverImage) -> Option<CoverAsset> {
    let mut format = detect_image_format(&cover.bytes, &cover.media_type)?;
    let mut bytes = cover.bytes;
    let mut aspect = None;
    if let Some(img_fmt) = to_crate_image_format(format)
        && let Ok((w, h)) = image::ImageReader::with_format(Cursor::new(&bytes), img_fmt).into_dimensions()
        && w > 0 && h > 0
    {
        aspect = Some((w as f32 / h as f32).clamp(0.45, 1.8));
        if w.max(h) > MAX_COVER_EDGE && format != ImageFormat::Gif
            && let Ok(decoded) = image::load_from_memory_with_format(&bytes, img_fmt)
        {
            let resized = decoded.thumbnail(TARGET_COVER_EDGE, TARGET_COVER_EDGE);
            let mut png = Vec::new();
            if resized.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png).is_ok() {
                bytes = png;
                format = ImageFormat::Png;
            }
        }
    }
    Some(CoverAsset { image: Arc::new(Image::from_bytes(format, bytes)), aspect })
}

#[derive(Default)]
struct CoverStore {
    cache: BookCoverCache,
    stamps: HashMap<PathBuf, (Instant, Option<(Option<SystemTime>, u64)>)>,
    waiters: HashMap<PathBuf, Vec<WeakEntity<Workspace>>>,
    pending: Vec<PathBuf>,
}

impl CoverStore {
    fn key_for(&mut self, path: &Path) -> Option<CoverKey> {
        let now = Instant::now();
        let stamp = if let Some((at, stamp)) = self.stamps.get(path) && now.duration_since(*at) < STAMP_TTL {
            *stamp
        } else {
            if self.stamps.len() > 2048 {
                self.stamps.retain(|_, (at, _)| now.duration_since(*at) < STAMP_TTL);
            }
            let fresh = path.fs_metadata().ok().map(|m| (m.modified().ok(), m.len()));
            self.stamps.insert(path.to_path_buf(), (now, fresh));
            fresh
        }?;
        Some(CoverKey { path: path.to_path_buf(), modified: stamp.0, size: stamp.1 })
    }

    fn add_waiter(&mut self, path: &Path, ws: WeakEntity<Workspace>) {
        let list = self.waiters.entry(path.to_path_buf()).or_default();
        if !list.iter().any(|w| w.entity_id() == ws.entity_id()) {
            list.push(ws);
        }
    }
}

thread_local! {
    static COVER_STORE: RefCell<CoverStore> = Default::default();
}

/// Non-blocking cover lookup: returns the cached cover if ready, or spawns a single
/// background extraction task and notifies `cx` once finished.
pub(crate) fn request_cover(path: &Path, cx: &mut Context<Workspace>) -> Option<CoverAsset> {
    let weak = cx.weak_entity();
    let start = COVER_STORE.with(|store| {
        let mut store = store.borrow_mut();
        let key = store.key_for(path)?;
        match store.cache.request(key.clone()) {
            CoverLookup::Hit(asset) => Some(Ok(asset)),
            CoverLookup::Loading => {
                store.add_waiter(&key.path, weak);
                None
            }
            CoverLookup::Missing => None,
            CoverLookup::StartLoad => {
                store.add_waiter(&key.path, weak);
                Some(Err(key))
            }
        }
    })?;
    match start {
        Ok(asset) => Some(asset),
        Err(key) => {
            spawn_cover_load(key, cx);
            None
        }
    }
}

/// Read-only cover lookup for render paths without `cx` (e.g. folder preview papers);
/// misses are queued and kicked off by [`flush_pending`].
pub(crate) fn peek_or_queue(path: &Path) -> Option<CoverAsset> {
    COVER_STORE.with(|store| {
        let mut store = store.borrow_mut();
        let key = store.key_for(path)?;
        let (asset, needs_load) = store.cache.peek(&key);
        if needs_load && !store.pending.iter().any(|p| p == path) {
            store.pending.push(path.to_path_buf());
        }
        asset
    })
}

/// Kick off background loads for any paths queued by [`peek_or_queue`] during this frame.
pub(crate) fn flush_pending(cx: &mut Context<Workspace>) {
    let paths = COVER_STORE.with(|store| std::mem::take(&mut store.borrow_mut().pending));
    for path in paths {
        let _ = request_cover(&path, cx);
    }
}

fn spawn_cover_load(key: CoverKey, cx: &mut Context<Workspace>) {
    let read_path = key.path.clone();
    let task = cx.background_executor().spawn(async move {
        let bytes = vfs::read(&read_path).ok()?;
        let cover = quiet_reader::extract_cover(&bytes)?;
        decode_cover_image(cover)
    });
    cx.spawn(async move |_this, cx| {
        let asset = task.await;
        let waiters = COVER_STORE.with(|store| {
            let mut store = store.borrow_mut();
            store.cache.finish(&key, asset);
            store.waiters.remove(&key.path).unwrap_or_default()
        });
        for waiter in waiters {
            let _ = waiter.update(cx, |_, cx| cx.notify());
        }
    }).detach();
}

fn mini_cover_shadow() -> Vec<BoxShadow> {
    if theme::dark() {
        vec![shadow::ring(theme::rgbaf(255, 255, 255, 0.16), 0.5), BoxShadow { color: theme::rgbaf(0, 0, 0, 0.45), offset: point(px(0.), px(1.)), blur_radius: px(2.), spread_radius: px(0.), inset: false }]
    } else {
        vec![shadow::ring(theme::rgbaf(0, 0, 0, 0.14), 0.5), BoxShadow { color: theme::rgbaf(0, 0, 0, 0.08), offset: point(px(0.), px(1.)), blur_radius: px(2.), spread_radius: px(0.), inset: false }]
    }
}

/// Book cover preview stage for a folder-grid document card (or folder preview paper when `compact`).
pub(crate) fn render_card_cover(cover: Option<&CoverAsset>, title: &str, compact: bool) -> Div {
    let stage_r = if compact { design::R - 4. } else { design::R };
    let stage_pad = if compact { 6. } else { 10. };
    let book_r = if compact { 4. } else { design::R - 6. };
    let stage = div().flex_1().min_h_0().w_full().rounded(px(stage_r)).bg(color::muted()).p(px(stage_pad))
        .flex().items_center().justify_center().overflow_hidden();
    match cover {
        Some(asset) => {
            let ratio = asset.aspect.unwrap_or(0.68);
            let mut frame = if ratio <= 0.95 {
                div().h_full().max_w_full()
            } else {
                div().w_full().max_h_full()
            };
            frame.style().aspect_ratio = Some(ratio);
            let crease_dark = theme::rgbaf(0, 0, 0, if theme::dark() { 0.24 } else { 0.09 });
            let crease_light = theme::rgbaf(255, 255, 255, if theme::dark() { 0.08 } else { 0.26 });
            stage.child(
                frame.relative().rounded(px(book_r)).bg(color::card()).shadow(shadow::frame()).overflow_hidden()
                    .child(img(asset.image.clone()).size_full().object_fit(ObjectFit::Contain))
                    .child(div().absolute().top_0().bottom_0().left_0().w(px(3.)).bg(crease_dark))
                    .child(div().absolute().top_0().bottom_0().left(px(3.)).w(px(1.)).bg(crease_light)),
            )
        }
        None => {
            let mut book = div().h_full().max_w_full();
            book.style().aspect_ratio = Some(0.68);
            let spine_w = if compact { 6. } else { 10. };
            let px_face = if compact { 5. } else { 9. };
            let py_face = if compact { 6. } else { 10. };
            let tag_size = if compact { 7. } else { 9. };
            let title_size = if compact { 9. } else { 11. };
            let title_lh = if compact { 12. } else { 15. };
            stage.child(
                book.relative().flex().rounded_l(px(2.)).rounded_r(px(book_r))
                    .bg(color::card()).shadow(shadow::frame()).overflow_hidden()
                    .child(div().w(px(spine_w)).h_full().flex_none().bg(color::secondary()).border_r_1().border_color(color::border()))
                    .child(
                        div().flex_1().min_w_0().h_full().px(px(px_face)).py(px(py_face)).flex().flex_col().justify_between()
                            .child(div().text_size(px(tag_size)).line_height(px(tag_size + 3.)).font_weight(FontWeight::MEDIUM).text_color(color::muted_foreground()).child("EPUB"))
                            .child(div().flex_1().min_h_0().py(px(3.)).flex().items_center().overflow_hidden().child(
                                div().w_full().text_size(px(title_size)).line_height(px(title_lh)).font_weight(FontWeight::MEDIUM).text_color(color::foreground()).child(title.to_string()),
                            ))
                            .child(div().w(px(if compact { 12. } else { 20. })).h(px(2.)).rounded_full().bg(color::border())),
                    ),
            )
        }
    }
}

/// Compact book cover thumbnail (18×24, 2px radius) for the folder list view; falls back to the file icon.
pub(crate) fn render_list_thumb(cover: Option<&CoverAsset>) -> AnyElement {
    match cover {
        Some(asset) => div().flex_none().size(px(24.)).mr(px(12.)).flex().items_center().justify_center()
            .child(
                div().w(px(18.)).h(px(24.)).rounded(px(2.)).bg(color::card()).shadow(mini_cover_shadow()).overflow_hidden()
                    .child(img(asset.image.clone()).size_full().object_fit(ObjectFit::Cover)),
            )
            .into_any_element(),
        None => crate::search::doc_icon_named("file-text").mr(px(12.)).into_any_element(),
    }
}

/// Miniature book cover thumbnail (14×18 desktop / 16×21 touch, 2px radius) for sidebar rows.
pub(crate) fn render_sidebar_thumb(cover: Option<&CoverAsset>, touch: bool) -> AnyElement {
    match cover {
        Some(asset) => {
            let (w, h) = if touch { (16., 21.) } else { (14., 18.) };
            div().w(px(w)).h(px(h)).rounded(px(2.)).bg(color::card()).shadow(mini_cover_shadow()).overflow_hidden()
                .child(img(asset.image.clone()).size_full().object_fit(ObjectFit::Cover))
                .into_any_element()
        }
        None => crate::ui::icon("file-text", crate::sidebar::ROW_ICON, Theme::icon()).into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::{BookCoverCache, CoverAsset, CoverKey, CoverLookup, detect_image_format};
    use gpui::{Image, ImageFormat};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, UNIX_EPOCH};

    fn dummy_asset() -> CoverAsset {
        CoverAsset { image: Arc::new(Image::from_bytes(ImageFormat::Png, b"\x89PNG\r\n\x1a\n".to_vec())), aspect: Some(0.68) }
    }

    fn key(name: &str, secs: u64, size: u64) -> CoverKey {
        CoverKey { path: PathBuf::from(name), modified: Some(UNIX_EPOCH + Duration::from_secs(secs)), size }
    }

    #[test]
    fn detect_image_format_prefers_magic_over_mislabeled_mime() {
        assert_eq!(detect_image_format(b"\x89PNG\r\n\x1a\nxxxx", "image/jpeg"), Some(ImageFormat::Png));
        assert_eq!(detect_image_format(b"\xFF\xD8\xFF\xE0xxxx", "image/png"), Some(ImageFormat::Jpeg));
        assert_eq!(detect_image_format(b"RIFF\x10\x00\x00\x00WEBPVP8 ", "application/octet-stream"), Some(ImageFormat::Webp));
        assert_eq!(detect_image_format(b"GIF89a\x01\x00\x01\x00", ""), Some(ImageFormat::Gif));
        assert_eq!(detect_image_format(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>", "image/png"), Some(ImageFormat::Svg));
        assert_eq!(detect_image_format(b"BM\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00", ""), Some(ImageFormat::Bmp));
        // Falls back to declared MIME when bytes lack known magic.
        assert_eq!(detect_image_format(b"opaque", "image/jpg; charset=binary"), Some(ImageFormat::Jpeg));
        assert_eq!(detect_image_format(b"opaque", "text/plain"), None);
        assert_eq!(detect_image_format(b"", "image/png"), None);
    }

    #[test]
    fn cover_cache_hits_dedups_loading_and_missing() {
        let mut cache = BookCoverCache::new(4);
        assert!(cache.is_empty());

        let k1 = key("/books/a.epub", 100, 1024);
        assert!(matches!(cache.request(k1.clone()), CoverLookup::StartLoad));
        // Second request while still loading deduplicates without spawning again.
        assert!(matches!(cache.request(k1.clone()), CoverLookup::Loading));
        assert!(cache.finish(&k1, Some(dummy_asset())));
        assert!(matches!(cache.request(k1.clone()), CoverLookup::Hit(_)));

        // Missing cover is cached and never triggers repeated disk reads.
        let k2 = key("/books/nocover.epub", 200, 512);
        assert!(matches!(cache.request(k2.clone()), CoverLookup::StartLoad));
        assert!(cache.finish(&k2, None));
        assert!(matches!(cache.request(k2.clone()), CoverLookup::Missing));
        assert!(!cache.peek(&k2).1);
    }

    #[test]
    fn cover_cache_invalidates_on_mtime_or_size_change() {
        let mut cache = BookCoverCache::new(4);
        let k_old = key("/books/same.epub", 100, 1024);
        assert!(matches!(cache.request(k_old.clone()), CoverLookup::StartLoad));
        assert!(cache.finish(&k_old, Some(dummy_asset())));
        assert!(matches!(cache.request(k_old.clone()), CoverLookup::Hit(_)));

        // Replacing the file with a newer mtime invalidates the cache.
        let k_mtime = key("/books/same.epub", 101, 1024);
        assert!(matches!(cache.request(k_mtime.clone()), CoverLookup::StartLoad));
        // Stale completion for k_old is ignored.
        assert!(!cache.finish(&k_old, None));
        assert!(matches!(cache.request(k_mtime.clone()), CoverLookup::Loading));
        assert!(cache.finish(&k_mtime, None));
        assert!(matches!(cache.request(k_mtime.clone()), CoverLookup::Missing));

        // Changing size also invalidates the cached Missing state.
        let k_size = key("/books/same.epub", 101, 2048);
        assert!(matches!(cache.request(k_size.clone()), CoverLookup::StartLoad));
        assert!(cache.finish(&k_size, Some(dummy_asset())));
        assert!(matches!(cache.request(k_size), CoverLookup::Hit(_)));
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn cover_cache_evicts_lru_at_capacity() {
        let mut cache = BookCoverCache::new(2);
        let (k1, k2, k3) = (key("/a.epub", 1, 10), key("/b.epub", 1, 10), key("/c.epub", 1, 10));
        assert!(matches!(cache.request(k1.clone()), CoverLookup::StartLoad));
        assert!(cache.finish(&k1, Some(dummy_asset())));
        assert!(matches!(cache.request(k2.clone()), CoverLookup::StartLoad));
        assert!(cache.finish(&k2, Some(dummy_asset())));
        // Touch k1 so k2 becomes least recently used.
        assert!(matches!(cache.request(k1.clone()), CoverLookup::Hit(_)));
        assert!(matches!(cache.request(k3.clone()), CoverLookup::StartLoad));
        assert!(cache.finish(&k3, Some(dummy_asset())));
        assert_eq!(cache.len(), 2);
        assert!(matches!(cache.request(k1), CoverLookup::Hit(_)));
        assert!(matches!(cache.request(k3), CoverLookup::Hit(_)));
        assert!(matches!(cache.request(k2), CoverLookup::StartLoad));
    }
}
