//! Sidecar persistence under `.quiet/reader/` (zero mutation of source `.epub` files).
//!
//! Phase 0 freezes the `ReaderStore<F: BookFs>` contract and path layout;
//! Agent B implements atomic persistence, fingerprinting, and LWW multi-device
//! annotation merging here.

use crate::annotation::{Annotation, BookIndexEntry, BookSidecarMeta, DeviceAnnotations, NoteSyncBaseline};
use crate::api::{ReaderError, Result};
use crate::fs::BookFs;
use crate::model::BookId;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Relative sidecar directory inside a Quiet library root.
pub const SIDECAR_DIR: &str = ".quiet/reader";

/// Maximum prefix length hashed when fingerprinting an `.epub` file (64 KiB).
pub const FINGERPRINT_HEAD_BYTES: usize = 64 * 1024;

/// Compute the lowercase hex SHA-256 of up to the first 64 KiB of an EPUB file.
pub fn compute_head_sha256(bytes: &[u8]) -> String {
    let head = &bytes[..bytes.len().min(FINGERPRINT_HEAD_BYTES)];
    let digest = Sha256::digest(head);
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

/// Sidecar repository for book indices, per-book metadata, per-device annotations,
/// and Markdown sync baselines.
pub struct ReaderStore<F: BookFs> {
    fs: F,
    library_root: PathBuf,
    device_id: String,
}

impl<F: BookFs> ReaderStore<F> {
    pub fn new(fs: F, library_root: PathBuf, device_id: impl Into<String>) -> Self {
        Self { fs, library_root, device_id: device_id.into() }
    }

    pub fn fs(&self) -> &F { &self.fs }
    pub fn library_root(&self) -> &Path { &self.library_root }
    pub fn device_id(&self) -> &str { &self.device_id }

    pub fn sidecar_root(&self) -> PathBuf {
        self.library_root.join(SIDECAR_DIR)
    }

    pub fn index_path(&self) -> PathBuf {
        self.sidecar_root().join("books.json")
    }

    pub fn book_dir(&self, book_id: &BookId) -> PathBuf {
        self.sidecar_root().join(book_id.as_str())
    }

    pub fn meta_path(&self, book_id: &BookId) -> PathBuf {
        self.book_dir(book_id).join("meta.json")
    }

    pub fn annotations_dir(&self, book_id: &BookId) -> PathBuf {
        self.book_dir(book_id).join("annotations")
    }

    pub fn device_annotations_path(&self, book_id: &BookId, device_id: &str) -> PathBuf {
        self.annotations_dir(book_id).join(format!("{device_id}.json"))
    }

    pub fn sync_baseline_path(&self, book_id: &BookId) -> PathBuf {
        self.book_dir(book_id).join("sync_state.json")
    }

    pub fn load_index(&self) -> Result<Vec<BookIndexEntry>> {
        Err(ReaderError::Unsupported("ReaderStore::load_index is reserved for Agent B".into()))
    }

    pub fn save_index(&self, _entries: &[BookIndexEntry]) -> Result<()> {
        Err(ReaderError::Unsupported("ReaderStore::save_index is reserved for Agent B".into()))
    }

    pub fn register_or_find_book(
        &self,
        _epub_rel_path: &str,
        _epub_bytes_head: &[u8],
        _file_size: u64,
        _title: &str,
    ) -> Result<BookIndexEntry> {
        Err(ReaderError::Unsupported("ReaderStore::register_or_find_book is reserved for Agent B".into()))
    }

    pub fn load_meta(&self, _book_id: &BookId) -> Result<Option<BookSidecarMeta>> {
        Err(ReaderError::Unsupported("ReaderStore::load_meta is reserved for Agent B".into()))
    }

    pub fn save_meta(&self, _meta: &BookSidecarMeta) -> Result<()> {
        Err(ReaderError::Unsupported("ReaderStore::save_meta is reserved for Agent B".into()))
    }

    pub fn load_annotations(&self, _book_id: &BookId) -> Result<Vec<Annotation>> {
        Err(ReaderError::Unsupported("ReaderStore::load_annotations is reserved for Agent B".into()))
    }

    pub fn load_device_annotations(&self, _book_id: &BookId) -> Result<DeviceAnnotations> {
        Err(ReaderError::Unsupported("ReaderStore::load_device_annotations is reserved for Agent B".into()))
    }

    pub fn save_device_annotations(&self, _book_id: &BookId, _device: &DeviceAnnotations) -> Result<()> {
        Err(ReaderError::Unsupported("ReaderStore::save_device_annotations is reserved for Agent B".into()))
    }

    pub fn upsert_annotation(&self, _annotation: Annotation) -> Result<Vec<Annotation>> {
        Err(ReaderError::Unsupported("ReaderStore::upsert_annotation is reserved for Agent B".into()))
    }

    pub fn soft_delete_annotation(&self, _book_id: &BookId, _ann_id: &str, _now: i64) -> Result<Option<Annotation>> {
        Err(ReaderError::Unsupported("ReaderStore::soft_delete_annotation is reserved for Agent B".into()))
    }

    pub fn restore_annotation(&self, _book_id: &BookId, _ann_id: &str, _now: i64) -> Result<Option<Annotation>> {
        Err(ReaderError::Unsupported("ReaderStore::restore_annotation is reserved for Agent B".into()))
    }

    pub fn load_sync_baseline(&self, _book_id: &BookId) -> Result<Option<NoteSyncBaseline>> {
        Err(ReaderError::Unsupported("ReaderStore::load_sync_baseline is reserved for Agent B".into()))
    }

    pub fn save_sync_baseline(&self, _baseline: &NoteSyncBaseline) -> Result<()> {
        Err(ReaderError::Unsupported("ReaderStore::save_sync_baseline is reserved for Agent B".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::MemBookFs;

    #[test]
    fn store_paths_and_head_fingerprint() {
        let store = ReaderStore::new(MemBookFs::new(), PathBuf::from("/lib"), "mac-1");
        let id = BookId::new("bk_01j9x7k2");
        assert_eq!(store.index_path(), PathBuf::from("/lib/.quiet/reader/books.json"));
        assert_eq!(store.meta_path(&id), PathBuf::from("/lib/.quiet/reader/bk_01j9x7k2/meta.json"));
        assert_eq!(
            store.device_annotations_path(&id, "mac-1"),
            PathBuf::from("/lib/.quiet/reader/bk_01j9x7k2/annotations/mac-1.json")
        );
        assert_eq!(store.sync_baseline_path(&id), PathBuf::from("/lib/.quiet/reader/bk_01j9x7k2/sync_state.json"));

        let h1 = compute_head_sha256(&vec![0xAB; FINGERPRINT_HEAD_BYTES + 128]);
        let h2 = compute_head_sha256(&vec![0xAB; FINGERPRINT_HEAD_BYTES]);
        assert_eq!(h1.len(), 64);
        assert_eq!(h1, h2);
    }
}
