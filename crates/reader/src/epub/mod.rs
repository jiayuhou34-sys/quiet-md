//! EPUB container access, metadata/TOC/spine extraction, and chapter caching.
//! Package data is opened through `rbook`; chapter bodies and resources are read
//! from the archive only when requested.

use crate::api::{ReaderError, Result};
use crate::fs::BookFs;
use crate::model::{BookChapter, BookMeta, SpineItem, TocItem};
use crate::xhtml::{XhtmlParseOptions, parse_xhtml_with_options};
use quick_xml::Reader as XmlReader;
use quick_xml::events::Event as XmlEvent;
use rbook::Epub;
use rbook::ebook::toc::TocEntryKind;
use rbook::epub::metadata::EpubVersion;
use rbook::epub::toc::EpubTocEntry;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

/// Extracted EPUB cover image bytes and resolved MIME media type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverImage {
    pub bytes: Vec<u8>,
    pub media_type: String,
}

/// Default number of parsed chapters kept hot in memory.
pub const DEFAULT_CHAPTER_CACHE_CAPACITY: usize = 5;
/// A stylesheet larger than this is not parsed: it can only be a print or a fixed-layout sheet.
const MAX_STYLESHEET_BYTES: usize = 512 * 1024;

/// Trait for caching parsed [`BookChapter`]s by spine index.
pub trait ChapterCache: Send + Sync {
    fn get(&mut self, spine_index: usize) -> Option<Arc<BookChapter>>;
    fn put(&mut self, spine_index: usize, chapter: Arc<BookChapter>);
    fn remove(&mut self, spine_index: usize) -> Option<Arc<BookChapter>>;
    fn clear(&mut self);
    fn len(&self) -> usize;
    fn capacity(&self) -> usize;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Simple bounded LRU implementation of [`ChapterCache`].
#[derive(Debug)]
pub struct LruChapterCache {
    capacity: usize,
    order: VecDeque<usize>,
    entries: HashMap<usize, Arc<BookChapter>>,
}

impl LruChapterCache {
    pub fn new(capacity: usize) -> Self {
        Self { capacity: capacity.max(1), order: VecDeque::new(), entries: HashMap::new() }
    }

    fn touch(&mut self, spine_index: usize) {
        if let Some(pos) = self.order.iter().position(|&i| i == spine_index) {
            self.order.remove(pos);
        }
        self.order.push_back(spine_index);
    }
}

impl Default for LruChapterCache {
    fn default() -> Self {
        Self::new(DEFAULT_CHAPTER_CACHE_CAPACITY)
    }
}

impl ChapterCache for LruChapterCache {
    fn get(&mut self, spine_index: usize) -> Option<Arc<BookChapter>> {
        let ch = self.entries.get(&spine_index).cloned()?;
        self.touch(spine_index);
        Some(ch)
    }

    fn put(&mut self, spine_index: usize, chapter: Arc<BookChapter>) {
        if !self.entries.contains_key(&spine_index) && self.entries.len() >= self.capacity
            && let Some(evict) = self.order.pop_front()
        {
            self.entries.remove(&evict);
        }
        self.entries.insert(spine_index, chapter);
        self.touch(spine_index);
    }

    fn remove(&mut self, spine_index: usize) -> Option<Arc<BookChapter>> {
        if let Some(pos) = self.order.iter().position(|&i| i == spine_index) {
            self.order.remove(pos);
        }
        self.entries.remove(&spine_index)
    }

    fn clear(&mut self) {
        self.order.clear();
        self.entries.clear();
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn capacity(&self) -> usize {
        self.capacity
    }
}

/// Format-agnostic interface over an opened EPUB package (implemented by [`EpubBook`]
/// and mockable in engine/UI tests).
pub trait EpubReader: Send + Sync {
    fn meta(&self) -> &BookMeta;
    fn toc(&self) -> &[TocItem];
    fn spine(&self) -> &[SpineItem];
    fn load_chapter(&mut self, spine_index: usize) -> Result<Arc<BookChapter>>;
    fn read_resource(&self, href: &str) -> Result<Vec<u8>>;
    fn cover_bytes(&self) -> Result<Option<Vec<u8>>>;
}

/// Primary `rbook`-backed EPUB reader handle.
pub struct EpubBook {
    book: Epub,
    meta: BookMeta,
    toc: Vec<TocItem>,
    spine: Vec<SpineItem>,
    package_dir: String,
    current_spine: usize,
    cache: LruChapterCache,
}

impl EpubBook {
    /// Open an EPUB archive from in-memory bytes (parses OPF/TOC lazily without decoding all chapters).
    pub fn open_bytes(bytes: Vec<u8>) -> Result<Self> {
        let book = Epub::read(Cursor::new(bytes)).map_err(|e| ReaderError::EpubParse(e.to_string()))?;
        let package_dir = normalize_path("", &book.package().directory().decode());
        let metadata = book.metadata();
        let cover_href = resolve_cover_from_epub(&book, &package_dir).map(|(href, _)| href);
        let mut meta = BookMeta {
            title: metadata.title().map(|v| v.value().trim().to_string()).unwrap_or_default(),
            authors: metadata.creators().map(|v| v.value().trim().to_string()).filter(|v| !v.is_empty()).collect(),
            language: metadata.language().map(|v| v.value().trim().to_string()).filter(|v| !v.is_empty()),
            description: metadata.description().map(|v| v.value().trim().to_string()).filter(|v| !v.is_empty()),
            cover_href,
            spine_count: book.spine().len(),
        };
        let spine = book.spine().iter().enumerate().map(|(index, entry)| {
            let manifest = entry.manifest_entry();
            SpineItem {
                index,
                href: manifest.map(|entry| normalize_path("", &entry.href().decode())).unwrap_or_default(),
                idref: entry.idref().to_string(),
                media_type: manifest.map(|entry| entry.media_type().to_string()).unwrap_or_default(),
            }
        }).collect::<Vec<_>>();
        meta.spine_count = spine.len();
        let toc = book.toc().contents().map(|root| root.iter().map(|entry| toc_item(entry, &spine)).collect()).unwrap_or_default();
        Ok(Self { book, meta, toc, spine, package_dir, current_spine: 0, cache: LruChapterCache::default() })
    }

    /// Open an EPUB archive through a [`BookFs`] abstraction.
    pub fn open_with_fs<F: BookFs>(fs: &F, path: &Path) -> Result<Self> {
        let bytes = fs.read(path)?;
        Self::open_bytes(bytes)
    }

    /// Parse the chapters immediately before and after `spine_index` into the LRU cache.
    pub fn prefetch_adjacent(&mut self, spine_index: usize) -> Result<()> {
        if spine_index >= self.spine.len() {
            return Err(ReaderError::SpineOutOfBounds { index: spine_index, count: self.spine.len() });
        }
        let current = self.current_spine;
        if spine_index > 0 { self.load_chapter(spine_index - 1)?; }
        if spine_index + 1 < self.spine.len() { self.load_chapter(spine_index + 1)?; }
        self.current_spine = current;
        Ok(())
    }

    pub fn cache(&self) -> &LruChapterCache {
        &self.cache
    }

    pub fn cache_mut(&mut self) -> &mut LruChapterCache {
        &mut self.cache
    }

    /// Extract the book's cover image and resolved MIME type using the shared 4-stage resolver.
    pub fn cover_image(&self) -> Result<Option<CoverImage>> {
        Ok(resolve_cover_from_epub(&self.book, &self.package_dir).map(|(_, cover)| cover))
    }

    fn fallback_title(&self, spine_index: usize) -> Option<String> {
        fn find(items: &[TocItem], spine_index: usize) -> Option<String> {
            for item in items {
                if item.spine_index == Some(spine_index) { return Some(item.title.clone()); }
                if let Some(title) = find(&item.children, spine_index) { return Some(title); }
            }
            None
        }
        find(&self.toc, spine_index).or_else(|| Some(self.spine[spine_index].idref.clone()))
    }

    /// The CSS the chapter links to, read from the archive: a book's headings and body are
    /// mostly styled from there rather than from an inline `<style>`.
    fn chapter_stylesheets(&self, chapter_href: &str, xhtml: &str) -> Vec<String> {
        stylesheet_hrefs(xhtml).into_iter().filter_map(|href| {
            let bytes = [normalize_path(chapter_href, &href), normalize_path(&self.package_dir, &href), normalize_path("", &href)]
                .into_iter()
                .find_map(|candidate| self.book.read_resource_bytes(format!("/{candidate}")).ok())?;
            (bytes.len() <= MAX_STYLESHEET_BYTES).then(|| String::from_utf8_lossy(&bytes).into_owned())
        }).collect()
    }

    fn resource_candidates(&self, href: &str) -> Vec<String> {
        let path = href.split('#').next().unwrap_or(href).split('?').next().unwrap_or(href).trim();
        let mut candidates = Vec::new();
        if path.starts_with('/') {
            candidates.push(normalize_path("", path));
        } else {
            let root = normalize_path("", path);
            if !self.package_dir.is_empty() && (root == self.package_dir || root.starts_with(&format!("{}/", self.package_dir))) {
                candidates.push(root.clone());
            }
            if let Some(chapter) = self.spine.get(self.current_spine) {
                candidates.push(normalize_path(&chapter.href, path));
            }
            candidates.push(normalize_path(&self.package_dir, path));
            candidates.push(root);
        }
        candidates.retain(|path| !path.is_empty());
        candidates
    }
}

impl EpubReader for EpubBook {
    fn meta(&self) -> &BookMeta { &self.meta }
    fn toc(&self) -> &[TocItem] { &self.toc }
    fn spine(&self) -> &[SpineItem] { &self.spine }

    fn load_chapter(&mut self, spine_index: usize) -> Result<Arc<BookChapter>> {
        if spine_index >= self.spine.len() {
            return Err(ReaderError::SpineOutOfBounds { index: spine_index, count: self.spine.len() });
        }
        if let Some(ch) = self.cache.get(spine_index) {
            self.current_spine = spine_index;
            return Ok(ch);
        }
        let item = self.spine[spine_index].clone();
        let entry = self.book.spine().get(spine_index)
            .and_then(|entry| entry.manifest_entry())
            .ok_or_else(|| ReaderError::EpubParse(format!("unresolved spine idref {:?}", item.idref)))?;
        let xhtml = entry.read_str().map_err(|e| ReaderError::EpubParse(format!("failed to read {}: {e}", item.href)))?;
        let options = XhtmlParseOptions { spine_index, fallback_title: self.fallback_title(spine_index), stylesheets: self.chapter_stylesheets(&item.href, &xhtml) };
        let chapter = Arc::new(parse_xhtml_with_options(&xhtml, &item.href, &options)?);
        self.cache.put(spine_index, Arc::clone(&chapter));
        self.current_spine = spine_index;
        Ok(chapter)
    }

    fn read_resource(&self, href: &str) -> Result<Vec<u8>> {
        let mut last_error = None;
        let mut tried = HashSet::new();
        for candidate in self.resource_candidates(href) {
            if !tried.insert(candidate.clone()) { continue; }
            match self.book.read_resource_bytes(format!("/{candidate}")) {
                Ok(bytes) => return Ok(bytes),
                Err(error) => last_error = Some(error.to_string()),
            }
        }
        Err(ReaderError::EpubParse(format!("resource {href:?} not found{}", last_error.map(|e| format!(": {e}")).unwrap_or_default())))
    }

    fn cover_bytes(&self) -> Result<Option<Vec<u8>>> {
        Ok(self.cover_image()?.map(|cover| cover.bytes))
    }
}

/// Extract a cover image from raw EPUB archive bytes without mutating the archive.
/// Supports EPUB 3 `cover-image`, EPUB 2 `<meta name="cover">`, XHTML/SVG cover wrappers
/// (`<guide>` / landmarks / first spine cover page), and manifest image name fallback.
pub fn extract_cover(bytes: &[u8]) -> Option<CoverImage> {
    let book = Epub::read(Cursor::new(bytes.to_vec())).ok()?;
    let package_dir = normalize_path("", &book.package().directory().decode());
    resolve_cover_from_epub(&book, &package_dir).map(|(_, cover)| cover)
}

/// Detect the real image MIME type from file header magic bytes.
pub fn sniff_image_media_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") { return Some("image/png"); }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF { return Some("image/jpeg"); }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") { return Some("image/gif"); }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" { return Some("image/webp"); }
    if bytes.len() >= 14 && &bytes[0..2] == b"BM" { return Some("image/bmp"); }
    if bytes.len() >= 4 && (&bytes[0..4] == b"II*\0" || &bytes[0..4] == b"MM\0*") { return Some("image/tiff"); }
    if bytes.len() >= 4 && &bytes[0..4] == b"\x00\x00\x01\x00" { return Some("image/x-icon"); }
    if looks_like_svg(bytes) { return Some("image/svg+xml"); }
    None
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(2048)];
    let Ok(mut s) = std::str::from_utf8(head) else { return false };
    s = s.trim_start_matches('\u{feff}');
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("<?") {
            let Some(end) = rest.find("?>") else { return false };
            s = &rest[end + 2..];
        } else if let Some(rest) = s.strip_prefix("<!--") {
            let Some(end) = rest.find("-->") else { return false };
            s = &rest[end + 3..];
        } else if s.len() >= 9 && s[..9].eq_ignore_ascii_case("<!doctype") {
            let Some(end) = s.find('>') else { return false };
            s = &s[end + 1..];
        } else {
            break;
        }
    }
    if s.len() < 4 || !s[..4].eq_ignore_ascii_case("<svg") { return false; }
    s.as_bytes().get(4).is_none_or(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/')
}

fn normalize_mime(declared: &str) -> Option<String> {
    let base = declared.split(';').next().unwrap_or(declared).trim().to_ascii_lowercase();
    if !base.starts_with("image/") { return None; }
    Some(match base.as_str() {
        "image/jpg" | "image/pjpeg" => "image/jpeg".to_string(),
        "image/x-ms-bmp" => "image/bmp".to_string(),
        "image/tif" => "image/tiff".to_string(),
        "image/vnd.microsoft.icon" => "image/x-icon".to_string(),
        _ => base,
    })
}

fn mime_from_href(href: &str) -> Option<&'static str> {
    let ext = Path::new(href).extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "svg" => Some("image/svg+xml"),
        "bmp" => Some("image/bmp"),
        "tif" | "tiff" => Some("image/tiff"),
        "ico" => Some("image/x-icon"),
        _ => None,
    }
}

fn resolve_media_type(bytes: &[u8], declared: Option<&str>, href: Option<&str>) -> Option<String> {
    if bytes.is_empty() { return None; }
    if let Some(sniffed) = sniff_image_media_type(bytes) { return Some(sniffed.to_string()); }
    if let Some(mt) = declared.and_then(normalize_mime) { return Some(mt); }
    href.and_then(mime_from_href).map(str::to_string)
}

fn is_html_media_type(mt: &str) -> bool {
    let base = mt.split(';').next().unwrap_or(mt).trim().to_ascii_lowercase();
    matches!(base.as_str(), "application/xhtml+xml" | "text/html" | "application/xml" | "text/xml")
}

fn percent_decode(input: &str) -> String {
    if !input.contains('%') { return input.to_string(); }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((h << 4) | l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn read_epub_resource(book: &Epub, base: &str, package_dir: &str, raw_href: &str) -> Option<(String, Vec<u8>)> {
    let trimmed = raw_href.split('#').next().unwrap_or(raw_href).split('?').next().unwrap_or(raw_href).trim();
    if trimmed.is_empty() { return None; }
    let decoded = percent_decode(trimmed);
    let mut candidates = Vec::new();
    for path in [trimmed, decoded.as_str()] {
        if path.starts_with('/') {
            candidates.push(normalize_path("", path));
        } else {
            if !base.is_empty() { candidates.push(normalize_path(base, path)); }
            if !package_dir.is_empty() { candidates.push(normalize_path(package_dir, path)); }
            candidates.push(normalize_path("", path));
        }
    }
    let mut tried = HashSet::new();
    for candidate in candidates {
        if candidate.is_empty() || !tried.insert(candidate.clone()) { continue; }
        if let Ok(bytes) = book.read_resource_bytes(format!("/{candidate}")) && !bytes.is_empty() {
            return Some((candidate, bytes));
        }
    }
    None
}

fn manifest_media_type(book: &Epub, normalized_href: &str) -> Option<String> {
    book.manifest().iter().find(|entry| normalize_path("", &entry.href().decode()).eq_ignore_ascii_case(normalized_href))
        .map(|entry| entry.media_type().to_string())
}

fn try_image_resource(book: &Epub, base: &str, package_dir: &str, href: &str, declared_mt: Option<&str>) -> Option<(String, CoverImage)> {
    let (resolved, bytes) = read_epub_resource(book, base, package_dir, href)?;
    let mt = declared_mt.map(str::to_string).or_else(|| manifest_media_type(book, &resolved));
    let media_type = resolve_media_type(&bytes, mt.as_deref(), Some(&resolved))?;
    Some((resolved, CoverImage { bytes, media_type }))
}

fn stylesheet_hrefs(xhtml: &str) -> Vec<String> {
    let mut reader = XmlReader::from_str(xhtml);
    reader.config_mut().check_end_names = false;
    let mut buf = Vec::new();
    let mut hrefs = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(XmlEvent::Start(e)) | Ok(XmlEvent::Empty(e)) => {
                let raw_name = e.name();
                let local = std::str::from_utf8(raw_name.as_ref()).unwrap_or("")
                    .rsplit(':').next().unwrap_or("").to_ascii_lowercase();
                if local == "link" {
                    let mut rel = String::new();
                    let mut href = String::new();
                    for attr in e.attributes().flatten() {
                        let key = std::str::from_utf8(attr.key.as_ref()).unwrap_or("").to_ascii_lowercase();
                        if let Ok(value) = attr.unescape_value() {
                            if key == "rel" { rel = value.trim().to_ascii_lowercase(); }
                            if key == "href" { href = value.trim().to_string(); }
                        }
                    }
                    let linked = rel.split_whitespace().any(|token| token == "stylesheet");
                    if linked && !href.is_empty() && !href.contains("://") && !href.to_ascii_lowercase().starts_with("data:") {
                        hrefs.push(href);
                    }
                }
            }
            Ok(XmlEvent::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    hrefs
}

fn extract_image_hrefs_from_xhtml(xhtml: &str) -> Vec<String> {
    let mut reader = XmlReader::from_str(xhtml);
    reader.config_mut().check_end_names = false;
    let mut buf = Vec::new();
    let mut hrefs = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(XmlEvent::Start(e)) | Ok(XmlEvent::Empty(e)) => {
                let raw_name = e.name();
                let local = std::str::from_utf8(raw_name.as_ref()).unwrap_or("")
                    .rsplit(':').next().unwrap_or("").to_ascii_lowercase();
                if matches!(local.as_str(), "img" | "image" | "object") {
                    for attr in e.attributes().flatten() {
                        let key = std::str::from_utf8(attr.key.as_ref()).unwrap_or("").to_ascii_lowercase();
                        let matched = match local.as_str() {
                            "img" => key == "src",
                            "image" => key == "href" || key.ends_with(":href"),
                            "object" => key == "data",
                            _ => false,
                        };
                        if matched && let Ok(val) = attr.unescape_value() {
                            let v = val.trim();
                            if !v.is_empty() && !v.to_ascii_lowercase().starts_with("data:") {
                                hrefs.push(v.to_string());
                            }
                        }
                    }
                }
            }
            Ok(XmlEvent::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    hrefs
}

fn try_cover_page(book: &Epub, package_dir: &str, page_href: &str) -> Option<(String, CoverImage)> {
    let (resolved, bytes) = read_epub_resource(book, package_dir, package_dir, page_href)?;
    let declared = manifest_media_type(book, &resolved);
    let is_svg = sniff_image_media_type(&bytes) == Some("image/svg+xml");
    // Direct raster image referenced from guide/meta.
    if !is_svg && let Some(mt) = sniff_image_media_type(&bytes) {
        return Some((resolved, CoverImage { bytes, media_type: mt.to_string() }));
    }
    // XHTML or SVG wrapper referencing an embedded cover image via <img> or <svg><image>.
    if is_svg || declared.as_deref().is_some_and(is_html_media_type) || matches!(
        Path::new(&resolved).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref(),
        Some("xhtml" | "html" | "htm" | "xml" | "svg")
    ) {
        let text = String::from_utf8_lossy(&bytes);
        for img_href in extract_image_hrefs_from_xhtml(&text) {
            if let Some(found) = try_image_resource(book, &resolved, package_dir, &img_href, None) {
                return Some(found);
            }
        }
    }
    if is_svg {
        return Some((resolved, CoverImage { bytes, media_type: "image/svg+xml".to_string() }));
    }
    if let Some(mt) = declared.as_deref().and_then(normalize_mime) {
        return Some((resolved, CoverImage { bytes, media_type: mt }));
    }
    None
}

fn collect_cover_landmarks(entry: EpubTocEntry<'_>, out: &mut Vec<String>) {
    let kind = entry.kind();
    let is_cover = kind == TocEntryKind::Cover || kind.as_str().eq_ignore_ascii_case("cover");
    if is_cover && let Some(href) = entry.href() {
        let path = normalize_path("", &href.path().decode());
        if !path.is_empty() && !out.contains(&path) { out.push(path); }
    }
    for child in entry.iter() { collect_cover_landmarks(child, out); }
}

fn is_likely_cover_page_name(id: &str, href: &str) -> bool {
    let stem = Path::new(href).file_stem().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    let id_low = id.to_ascii_lowercase();
    const NEEDLES: &[&str] = &["cover", "titlepage", "title-page", "title_page", "frontcover", "front-cover", "fengmian", "jacket", "halftitle"];
    NEEDLES.iter().any(|n| stem.contains(n) || id_low.contains(n))
}

fn cover_name_rank(id: &str, href: &str) -> Option<u8> {
    let id_low = id.to_ascii_lowercase();
    let href_low = href.to_ascii_lowercase();
    let stem = Path::new(&href_low).file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if stem == "cover" || id_low == "cover" || id_low == "cover-image" || id_low == "cover_image" { return Some(0); }
    if stem.starts_with("cover") || id_low.starts_with("cover") { return Some(1); }
    if stem.contains("cover") || id_low.contains("cover") || href_low.contains("cover") || stem.contains("fengmian") || id_low.contains("fengmian") {
        return Some(2);
    }
    None
}

fn resolve_cover_from_epub(book: &Epub, package_dir: &str) -> Option<(String, CoverImage)> {
    // 1. EPUB 3: manifest item with `properties="cover-image"`.
    for entry in book.manifest().by_property("cover-image") {
        let href = normalize_path("", &entry.href().decode());
        let mt = entry.media_type();
        let found = if is_html_media_type(mt) {
            try_cover_page(book, package_dir, &href)
        } else {
            try_image_resource(book, "", package_dir, &href, Some(mt))
        };
        if found.is_some() { return found; }
    }

    // 2. EPUB 2: `<meta name="cover" content="..."/>` (manifest id or direct href).
    let mut meta_vals = Vec::new();
    for meta in book.metadata().by_property("cover") {
        let v = meta.value().trim();
        if !v.is_empty() && !meta_vals.iter().any(|s: &String| s == v) { meta_vals.push(v.to_string()); }
    }
    for meta in book.metadata().iter() {
        if meta.property().as_str().eq_ignore_ascii_case("cover") {
            let v = meta.value().trim();
            if !v.is_empty() && !meta_vals.iter().any(|s: &String| s == v) { meta_vals.push(v.to_string()); }
        }
    }
    for val in &meta_vals {
        let by_id = book.manifest().by_id(val).or_else(|| book.manifest().iter().find(|e| e.id().eq_ignore_ascii_case(val)));
        if let Some(entry) = by_id {
            let href = normalize_path("", &entry.href().decode());
            let mt = entry.media_type();
            let found = if is_html_media_type(mt) {
                try_cover_page(book, package_dir, &href)
            } else {
                try_image_resource(book, "", package_dir, &href, Some(mt))
            };
            if found.is_some() { return found; }
        }
        // Non-standard EPUB 2 where `content` is a direct href or filename.
        let norm_val = normalize_path(package_dir, val);
        let by_href = book.manifest().iter().find(|e| {
            let h = normalize_path("", &e.href().decode());
            h.eq_ignore_ascii_case(val) || h.eq_ignore_ascii_case(&norm_val) || h.to_ascii_lowercase().ends_with(&format!("/{}", val.to_ascii_lowercase()))
        });
        if let Some(entry) = by_href {
            let href = normalize_path("", &entry.href().decode());
            let mt = entry.media_type();
            let found = if is_html_media_type(mt) {
                try_cover_page(book, package_dir, &href)
            } else {
                try_image_resource(book, "", package_dir, &href, Some(mt))
            };
            if found.is_some() { return found; }
        }
        if let Some(found) = try_image_resource(book, package_dir, package_dir, val, None) {
            return Some(found);
        }
    }

    // 3. XHTML / SVG cover wrapper: OPF `<guide><reference type="cover">`, EPUB 3 landmarks, or first spine cover page.
    let mut cover_pages = Vec::new();
    for root in [
        book.toc().landmarks(),
        book.toc().by_kind_version(TocEntryKind::Landmarks, EpubVersion::EPUB2),
        book.toc().by_kind_version(TocEntryKind::Landmarks, EpubVersion::EPUB3),
    ].into_iter().flatten() {
        collect_cover_landmarks(root, &mut cover_pages);
    }
    if let Some(first_spine) = book.spine().get(0).and_then(|s| s.manifest_entry()) {
        let href = normalize_path("", &first_spine.href().decode());
        if (is_likely_cover_page_name(first_spine.id(), &href) || first_spine.properties().has_property("svg"))
            && !href.is_empty() && !cover_pages.contains(&href)
        {
            cover_pages.push(href);
        }
    }
    for page_href in &cover_pages {
        if let Some(found) = try_cover_page(book, package_dir, page_href) {
            return Some(found);
        }
    }

    // 4. Manifest image fallback: `image/*` item whose `id` or `href` contains `cover`.
    let mut candidates: Vec<(u8, String, String)> = book.manifest().iter().filter_map(|entry| {
        let mt = entry.media_type();
        let href = normalize_path("", &entry.href().decode());
        let is_img = mt.to_ascii_lowercase().starts_with("image/") || mime_from_href(&href).is_some();
        if !is_img { return None; }
        let rank = cover_name_rank(entry.id(), &href)?;
        Some((rank, href, mt.to_string()))
    }).collect();
    candidates.sort_by_key(|(rank, _, _)| *rank);
    for (_, href, mt) in candidates {
        if let Some(found) = try_image_resource(book, "", package_dir, &href, Some(&mt)) {
            return Some(found);
        }
    }
    None
}

fn toc_item(entry: EpubTocEntry<'_>, spine: &[SpineItem]) -> TocItem {
    let (href, fragment) = entry.href().map(|href| {
        let path = normalize_path("", &href.path().decode());
        let fragment = href.fragment().map(str::to_string).filter(|s| !s.is_empty());
        (path, fragment)
    }).unwrap_or_default();
    let spine_index = spine.iter().find(|item| item.href == href).map(|item| item.index);
    TocItem {
        title: entry.label().split_whitespace().collect::<Vec<_>>().join(" "),
        href,
        fragment,
        spine_index,
        children: entry.iter().map(|child| toc_item(child, spine)).collect(),
    }
}

fn normalize_path(base: &str, path: &str) -> String {
    let mut parts = Vec::new();
    if !path.starts_with('/') {
        let base = if base.rsplit_once('/').is_some_and(|(_, name)| name.contains('.')) {
            base.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("")
        } else { base };
        parts.extend(base.split('/').filter(|part| !part.is_empty()));
    }
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => { parts.pop(); }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_chapter_cache_evicts_least_recently_used() {
        let mut cache = LruChapterCache::new(2);
        let mk = |i| Arc::new(BookChapter { spine_index: i, href: format!("ch{i}.xhtml"), ..Default::default() });
        cache.put(0, mk(0));
        cache.put(1, mk(1));
        assert!(cache.get(0).is_some()); // 0 is now most-recently used
        cache.put(2, mk(2)); // evicts 1
        assert!(cache.get(1).is_none());
        assert!(cache.get(0).is_some());
        assert!(cache.get(2).is_some());
        assert_eq!(cache.len(), 2);
    }
}
