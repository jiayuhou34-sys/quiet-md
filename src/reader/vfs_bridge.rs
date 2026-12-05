use fdl_core::vfs::{self, PathExt};
use quiet_reader::BookFs;
use std::io;
use std::path::{Path, PathBuf};

/// `quiet_reader` and Quiet's document engine share the same native / in-memory filesystem.
#[derive(Clone, Copy, Debug, Default)]
pub struct VfsBookFs;

impl BookFs for VfsBookFs {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> { vfs::read(path) }
    fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> { vfs::write(path, bytes) }

    fn write_atomic(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) { vfs::create_dir_all(parent)?; }
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
        let tmp = PathBuf::from(tmp);
        let result = vfs::write(&tmp, bytes).and_then(|_| vfs::rename(&tmp, path));
        if result.is_err() { let _ = vfs::remove_file(&tmp); }
        result
    }

    fn exists(&self, path: &Path) -> bool { path.fs_exists() }
    fn create_dir_all(&self, path: &Path) -> io::Result<()> { vfs::create_dir_all(path) }
    fn remove_file(&self, path: &Path) -> io::Result<()> { vfs::remove_file(path) }

    fn modified_ms(&self, path: &Path) -> io::Result<u64> {
        let at = path.fs_metadata()?.modified()?;
        Ok(at.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis().min(u64::MAX as u128) as u64)
    }

    fn list_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        let mut out = vec![];
        for entry in path.fs_read_dir()? { out.push(entry?.path()); }
        out.sort();
        Ok(out)
    }
}
