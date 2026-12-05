//! Platform-neutral filesystem abstraction for the reader engine.
//!
//! Desktop bridges to Quiet's VFS or `StdBookFs`; unit tests use `MemBookFs`
//! for deterministic, zero-disk-IO execution; mobile / WASM can plug in their
//! own storage adapters.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock};
use web_time::{SystemTime, UNIX_EPOCH};

/// Minimal filesystem interface required by the reader engine, sidecar store,
/// and Markdown note sync engine.
pub trait BookFs: Send + Sync {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;
    fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;
    fn write_atomic(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;
    fn exists(&self, path: &Path) -> bool;
    fn create_dir_all(&self, path: &Path) -> io::Result<()>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    fn modified_ms(&self, path: &Path) -> io::Result<u64>;
    fn list_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>>;

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        let bytes = self.read(path)?;
        String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    fn write_atomic_str(&self, path: &Path, text: &str) -> io::Result<()> {
        self.write_atomic(path, text.as_bytes())
    }
}

impl<F: BookFs + ?Sized> BookFs for Arc<F> {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> { (**self).read(path) }
    fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> { (**self).write(path, bytes) }
    fn write_atomic(&self, path: &Path, bytes: &[u8]) -> io::Result<()> { (**self).write_atomic(path, bytes) }
    fn exists(&self, path: &Path) -> bool { (**self).exists(path) }
    fn create_dir_all(&self, path: &Path) -> io::Result<()> { (**self).create_dir_all(path) }
    fn remove_file(&self, path: &Path) -> io::Result<()> { (**self).remove_file(path) }
    fn modified_ms(&self, path: &Path) -> io::Result<u64> { (**self).modified_ms(path) }
    fn list_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> { (**self).list_dir(path) }
}

/// Standard filesystem implementation backed by `std::fs`.
#[derive(Clone, Copy, Debug, Default)]
pub struct StdBookFs;

impl BookFs for StdBookFs {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        std::fs::write(path, bytes)
    }

    fn write_atomic(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        if !parent.exists() {
            std::fs::create_dir_all(parent)?;
        }
        let stem = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
        let tmp = parent.join(format!(".{stem}.{}.tmp", uuid::Uuid::new_v4().simple()));
        if let Err(e) = std::fs::write(&tmp, bytes) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        if let Err(e) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(())
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    fn modified_ms(&self, path: &Path) -> io::Result<u64> {
        let modified = std::fs::metadata(path)?.modified()?;
        let dur = modified.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        Ok(dur.as_millis().min(u64::MAX as u128) as u64)
    }

    fn list_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(path)? {
            out.push(entry?.path());
        }
        out.sort();
        Ok(out)
    }
}

#[derive(Clone, Debug)]
struct MemFile {
    bytes: Vec<u8>,
    modified_ms: u64,
}

#[derive(Default, Debug)]
struct MemState {
    files: BTreeMap<PathBuf, MemFile>,
    dirs: BTreeSet<PathBuf>,
    clock_ms: u64,
}

impl MemState {
    fn next_ms(&mut self) -> u64 {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        self.clock_ms = self.clock_ms.max(now).saturating_add(1);
        self.clock_ms
    }

    fn record_ancestors(&mut self, path: &Path) {
        let mut cur = path.parent();
        while let Some(p) = cur {
            if p.as_os_str().is_empty() { break; }
            self.dirs.insert(p.to_path_buf());
            cur = p.parent();
        }
    }
}

/// Thread-safe in-memory filesystem for deterministic unit tests without disk IO.
#[derive(Clone, Debug, Default)]
pub struct MemBookFs {
    state: Arc<RwLock<MemState>>,
}

impl MemBookFs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Override a file's modification timestamp (milliseconds since UNIX epoch) in tests.
    pub fn set_modified_ms(&self, path: &Path, ms: u64) -> io::Result<()> {
        let key = normalize_path(path);
        let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
        let file = guard.files.get_mut(&key).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("file not found: {}", key.display())))?;
        file.modified_ms = ms;
        Ok(())
    }

    /// Snapshot of all file paths currently stored in memory (sorted).
    pub fn all_files(&self) -> Vec<PathBuf> {
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        guard.files.keys().cloned().collect()
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() { out.push(comp.as_os_str()); }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() { PathBuf::from(".") } else { out }
}

impl BookFs for MemBookFs {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let key = normalize_path(path);
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        guard.files.get(&key).map(|f| f.bytes.clone()).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("file not found: {}", key.display())))
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let key = normalize_path(path);
        let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
        if guard.dirs.contains(&key) {
            return Err(io::Error::new(io::ErrorKind::IsADirectory, format!("path is a directory: {}", key.display())));
        }
        guard.record_ancestors(&key);
        let modified_ms = guard.next_ms();
        guard.files.insert(key, MemFile { bytes: bytes.to_vec(), modified_ms });
        Ok(())
    }

    fn write_atomic(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.write(path, bytes)
    }

    fn exists(&self, path: &Path) -> bool {
        let key = normalize_path(path);
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        guard.files.contains_key(&key) || guard.dirs.contains(&key)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        let key = normalize_path(path);
        let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
        if guard.files.contains_key(&key) {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("file exists at directory path: {}", key.display())));
        }
        guard.record_ancestors(&key);
        guard.dirs.insert(key);
        Ok(())
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        let key = normalize_path(path);
        let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
        guard.files.remove(&key).map(|_| ()).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("file not found: {}", key.display())))
    }

    fn modified_ms(&self, path: &Path) -> io::Result<u64> {
        let key = normalize_path(path);
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        guard.files.get(&key).map(|f| f.modified_ms).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("file not found: {}", key.display())))
    }

    fn list_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        let dir = normalize_path(path);
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        if !guard.dirs.contains(&dir) {
            return Err(io::Error::new(io::ErrorKind::NotFound, format!("directory not found: {}", dir.display())));
        }
        let mut children = BTreeSet::new();
        for f in guard.files.keys() {
            if f.parent() == Some(dir.as_path()) {
                children.insert(f.clone());
            }
        }
        for d in &guard.dirs {
            if d != &dir && d.parent() == Some(dir.as_path()) {
                children.insert(d.clone());
            }
        }
        Ok(children.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_fs_crud_list_and_mtime() {
        let fs = MemBookFs::new();
        let root = Path::new("/lib/.quiet/reader");
        fs.create_dir_all(root).unwrap();
        assert!(fs.exists(root));

        let f1 = root.join("books.json");
        let f2 = root.join("bk_1/meta.json");
        fs.write(&f1, b"[]").unwrap();
        fs.write_atomic_str(&f2, r#"{"ok":true}"#).unwrap();

        assert!(fs.exists(&f1));
        assert_eq!(fs.read_to_string(&f1).unwrap(), "[]");
        assert_eq!(fs.read_to_string(&f2).unwrap(), r#"{"ok":true}"#);

        let t1 = fs.modified_ms(&f1).unwrap();
        fs.write_atomic(&f1, b"[1]").unwrap();
        let t2 = fs.modified_ms(&f1).unwrap();
        assert!(t2 > t1);

        fs.set_modified_ms(&f1, 123456).unwrap();
        assert_eq!(fs.modified_ms(&f1).unwrap(), 123456);

        let listed = fs.list_dir(root).unwrap();
        assert_eq!(listed, vec![root.join("bk_1"), root.join("books.json")]);

        fs.remove_file(&f1).unwrap();
        assert!(!fs.exists(&f1));
        assert!(fs.read(&f1).is_err());
    }

    #[test]
    fn mem_fs_normalizes_dot_segments() {
        let fs = MemBookFs::new();
        fs.write(Path::new("/a/./b/../c.txt"), b"hello").unwrap();
        assert_eq!(fs.read(Path::new("/a/c.txt")).unwrap(), b"hello");
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn std_fs_write_atomic_roundtrip() {
        let dir = std::env::temp_dir().join(format!("quiet_reader_fs_{}", uuid::Uuid::new_v4().simple()));
        let fs = StdBookFs;
        fs.create_dir_all(&dir).unwrap();
        let file = dir.join("note.md");
        fs.write_atomic_str(&file, "hello").unwrap();
        assert!(fs.exists(&file));
        assert_eq!(fs.read_to_string(&file).unwrap(), "hello");
        assert!(fs.modified_ms(&file).unwrap() > 0);
        assert_eq!(fs.list_dir(&dir).unwrap(), vec![file.clone()]);
        fs.remove_file(&file).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
