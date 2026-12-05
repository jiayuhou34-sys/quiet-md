//! Sidecar persistence under `.quiet/reader/` (zero mutation of source `.epub` files).
//!
//! All writes are atomic and all paths are resolved through [`BookFs`], keeping
//! source books untouched and making the store usable on every reader platform.

use crate::annotation::{Annotation, BookIndexEntry, BookSidecarMeta, DeviceAnnotations, NoteSyncBaseline};
use crate::api::Result;
use crate::fs::BookFs;
use crate::model::BookId;
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use web_time::{SystemTime, UNIX_EPOCH};

/// Relative sidecar directory inside a Quiet library root.
pub const SIDECAR_DIR: &str = ".quiet/reader";

/// Maximum prefix length hashed when fingerprinting an `.epub` file (64 KiB).
pub const FINGERPRINT_HEAD_BYTES: usize = 64 * 1024;
const TOMBSTONE_RETENTION_MS: i64 = 30 * 24 * 60 * 60 * 1000;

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

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis().min(i64::MAX as u128) as i64)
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

    fn read_json<T: DeserializeOwned>(&self, path: &Path) -> Result<Option<T>> {
        match self.fs.read(path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn write_json<T: Serialize + ?Sized>(&self, path: &Path, value: &T) -> Result<()> {
        if let Some(parent) = path.parent() {
            self.fs.create_dir_all(parent)?;
        }
        let mut bytes = serde_json::to_vec_pretty(value)?;
        bytes.push(b'\n');
        self.fs.write_atomic(path, &bytes)?;
        Ok(())
    }

    pub fn load_index(&self) -> Result<Vec<BookIndexEntry>> {
        Ok(self.read_json(&self.index_path())?.unwrap_or_default())
    }

    pub fn save_index(&self, entries: &[BookIndexEntry]) -> Result<()> {
        self.write_json(&self.index_path(), entries)
    }

    pub fn register_or_find_book(
        &self,
        epub_rel_path: &str,
        epub_bytes_head: &[u8],
        file_size: u64,
        title: &str,
    ) -> Result<BookIndexEntry> {
        let mut entries = self.load_index()?;
        let fingerprint = compute_head_sha256(epub_bytes_head);
        let now = now_ms();
        let found = entries
            .iter()
            .position(|entry| entry.epub_rel_path == epub_rel_path)
            .or_else(|| entries.iter().position(|entry| entry.head_sha256 == fingerprint && entry.file_size == file_size));
        if let Some(index) = found {
            entries[index].epub_rel_path = epub_rel_path.into();
            entries[index].head_sha256 = fingerprint;
            entries[index].file_size = file_size;
            entries[index].title = title.into();
            entries[index].updated_at = now;
            let entry = entries[index].clone();
            self.save_index(&entries)?;
            return Ok(entry);
        }

        let mut book_id = BookId::generate();
        while entries.iter().any(|entry| entry.book_id == book_id) {
            book_id = BookId::generate();
        }
        let entry = BookIndexEntry {
            book_id,
            epub_rel_path: epub_rel_path.into(),
            head_sha256: fingerprint,
            file_size,
            note_rel_path: None,
            title: title.into(),
            updated_at: now,
        };
        entries.push(entry.clone());
        self.save_index(&entries)?;
        Ok(entry)
    }

    pub fn load_meta(&self, book_id: &BookId) -> Result<Option<BookSidecarMeta>> {
        self.read_json(&self.meta_path(book_id))
    }

    pub fn save_meta(&self, meta: &BookSidecarMeta) -> Result<()> {
        self.write_json(&self.meta_path(&meta.book_id), meta)
    }

    fn load_merged_annotations(&self, book_id: &BookId, prune_expired: bool) -> Result<Vec<Annotation>> {
        let dir = self.annotations_dir(book_id);
        let paths = match self.fs.list_dir(&dir) {
            Ok(paths) => paths,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e.into()),
        };
        let cutoff = now_ms().saturating_sub(TOMBSTONE_RETENTION_MS);
        let mut merged = BTreeMap::<String, Annotation>::new();
        for path in paths.into_iter().filter(|path| path.extension().and_then(|s| s.to_str()) == Some("json")) {
            let Some(device) = self.read_json::<DeviceAnnotations>(&path)? else { continue };
            for ann in device.annotations {
                if prune_expired && ann.deleted && ann.updated_at < cutoff {
                    continue;
                }
                merge_annotation(&mut merged, ann);
            }
        }
        let mut annotations: Vec<_> = merged.into_values().collect();
        annotations.sort_by(Annotation::cmp_position);
        Ok(annotations)
    }

    pub fn load_annotations(&self, book_id: &BookId) -> Result<Vec<Annotation>> {
        self.load_merged_annotations(book_id, true)
    }

    pub fn load_device_annotations(&self, book_id: &BookId) -> Result<DeviceAnnotations> {
        Ok(self.read_json(&self.device_annotations_path(book_id, &self.device_id))?.unwrap_or_else(|| DeviceAnnotations {
            device_id: self.device_id.clone(),
            annotations: vec![],
            updated_at: 0,
        }))
    }

    pub fn save_device_annotations(&self, book_id: &BookId, device: &DeviceAnnotations) -> Result<()> {
        self.write_json(&self.device_annotations_path(book_id, &device.device_id), device)
    }

    fn merge_into_device(&self, book_id: &BookId, annotation: Annotation, now: i64) -> Result<()> {
        let mut device = self.load_device_annotations(book_id)?;
        let mut by_id: BTreeMap<String, Annotation> = device.annotations.drain(..).map(|ann| (ann.id.clone(), ann)).collect();
        merge_annotation(&mut by_id, annotation);
        device.annotations = by_id.into_values().collect();
        device.annotations.sort_by(Annotation::cmp_position);
        device.updated_at = now;
        self.save_device_annotations(book_id, &device)
    }

    pub fn upsert_annotation(&self, annotation: Annotation) -> Result<Vec<Annotation>> {
        let book_id = annotation.book_id.clone();
        let now = now_ms().max(annotation.updated_at).max(annotation.note_updated_at);
        self.merge_into_device(&book_id, annotation, now)?;
        self.load_annotations(&book_id)
    }

    pub fn soft_delete_annotation(&self, book_id: &BookId, ann_id: &str, now: i64) -> Result<Option<Annotation>> {
        self.set_deleted(book_id, ann_id, now, true)
    }

    pub fn restore_annotation(&self, book_id: &BookId, ann_id: &str, now: i64) -> Result<Option<Annotation>> {
        self.set_deleted(book_id, ann_id, now, false)
    }

    fn set_deleted(&self, book_id: &BookId, ann_id: &str, now: i64, deleted: bool) -> Result<Option<Annotation>> {
        let Some(mut annotation) = self.load_merged_annotations(book_id, false)?.into_iter().find(|ann| ann.id == ann_id) else {
            return Ok(None);
        };
        annotation.deleted = deleted;
        annotation.updated_at = now;
        self.merge_into_device(book_id, annotation.clone(), now)?;
        Ok(Some(annotation))
    }

    pub fn load_sync_baseline(&self, book_id: &BookId) -> Result<Option<NoteSyncBaseline>> {
        self.read_json(&self.sync_baseline_path(book_id))
    }

    pub fn save_sync_baseline(&self, baseline: &NoteSyncBaseline) -> Result<()> {
        self.write_json(&self.sync_baseline_path(&baseline.book_id), baseline)
    }
}

fn merge_annotation(merged: &mut BTreeMap<String, Annotation>, incoming: Annotation) {
    let id = incoming.id.clone();
    let Some(existing) = merged.get(&id) else {
        merged.insert(id, incoming);
        return;
    };
    let created_at = existing.created_at.min(incoming.created_at);
    let (note, note_updated_at) = if incoming.note_updated_at >= existing.note_updated_at {
        (incoming.note.clone(), incoming.note_updated_at)
    } else {
        (existing.note.clone(), existing.note_updated_at)
    };
    let mut winner = if incoming.updated_at >= existing.updated_at { incoming } else { existing.clone() };
    winner.created_at = created_at;
    winner.note = note;
    winner.note_updated_at = note_updated_at;
    merged.insert(id, winner);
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
