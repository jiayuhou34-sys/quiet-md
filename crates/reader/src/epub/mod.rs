//! EPUB container access, metadata/TOC/spine extraction, and chapter caching.
//! Package data is opened through `rbook`; chapter bodies and resources are read
//! from the archive only when requested.

use crate::api::{ReaderError, Result};
use crate::fs::BookFs;
use crate::model::{BookChapter, BookMeta, SpineItem, TocItem};
use crate::xhtml::{XhtmlParseOptions, parse_xhtml_with_options};
use rbook::Epub;
use rbook::epub::toc::EpubTocEntry;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

/// Default number of parsed chapters kept hot in memory.
pub const DEFAULT_CHAPTER_CACHE_CAPACITY: usize = 5;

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
        let mut meta = BookMeta {
            title: metadata.title().map(|v| v.value().trim().to_string()).unwrap_or_default(),
            authors: metadata.creators().map(|v| v.value().trim().to_string()).filter(|v| !v.is_empty()).collect(),
            language: metadata.language().map(|v| v.value().trim().to_string()).filter(|v| !v.is_empty()),
            description: metadata.description().map(|v| v.value().trim().to_string()).filter(|v| !v.is_empty()),
            cover_href: book.manifest().cover_image().map(|entry| normalize_path("", &entry.href().decode())),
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
        let options = XhtmlParseOptions { spine_index, fallback_title: self.fallback_title(spine_index) };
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
        match self.meta.cover_href.as_deref() {
            Some(href) => self.read_resource(href).map(Some),
            None => Ok(None),
        }
    }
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
