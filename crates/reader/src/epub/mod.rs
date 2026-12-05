//! EPUB container access, metadata/TOC/spine extraction, and chapter caching.
//!
//! Phase 0 defines the trait boundaries and skeletons; Agent A implements the
//! full `rbook`-backed EPUB 2/3 parser and lazy LRU chapter cache here.

use crate::api::{ReaderError, Result};
use crate::fs::BookFs;
use crate::model::{BookChapter, BookMeta, SpineItem, TocItem};
use std::collections::{HashMap, VecDeque};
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

/// Primary `rbook`-backed EPUB reader handle (skeleton; Agent A fills in the implementation).
pub struct EpubBook {
    meta: BookMeta,
    toc: Vec<TocItem>,
    spine: Vec<SpineItem>,
    cache: LruChapterCache,
}

impl EpubBook {
    /// Open an EPUB archive from in-memory bytes (parses OPF/TOC lazily without decoding all chapters).
    pub fn open_bytes(_bytes: Vec<u8>) -> Result<Self> {
        Err(ReaderError::Unsupported("EpubBook::open_bytes is reserved for Agent A".into()))
    }

    /// Open an EPUB archive through a [`BookFs`] abstraction.
    pub fn open_with_fs<F: BookFs>(fs: &F, path: &Path) -> Result<Self> {
        let bytes = fs.read(path)?;
        Self::open_bytes(bytes)
    }

    pub fn cache(&self) -> &LruChapterCache {
        &self.cache
    }

    pub fn cache_mut(&mut self) -> &mut LruChapterCache {
        &mut self.cache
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
            return Ok(ch);
        }
        Err(ReaderError::Unsupported("EpubBook::load_chapter is reserved for Agent A".into()))
    }

    fn read_resource(&self, _href: &str) -> Result<Vec<u8>> {
        Err(ReaderError::Unsupported("EpubBook::read_resource is reserved for Agent A".into()))
    }

    fn cover_bytes(&self) -> Result<Option<Vec<u8>>> {
        match self.meta.cover_href.as_deref() {
            Some(href) => self.read_resource(href).map(Some),
            None => Ok(None),
        }
    }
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
