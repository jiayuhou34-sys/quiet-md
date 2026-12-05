//! Bidirectional Markdown reading-note synchronization (`读书笔记/<书名>/<书名> · 读书笔记.md`).
//!
//! Phase 0 freezes the configuration, parsed note types, sync outcome, and
//! `NoteSyncEngine<F: BookFs>` signatures; Agent B implements forward/reverse
//! Callout syncing, loop prevention, and non-destructive conflict handling here.

use crate::annotation::{Annotation, BookSidecarMeta, NoteLink, NoteSyncBaseline};
use crate::api::{ReaderError, Result};
use crate::fs::BookFs;
use crate::model::{BookId, BookMeta};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Default top-level folder inside a Quiet library where reading notes live.
pub const DEFAULT_NOTES_ROOT_DIR: &str = "读书笔记";

/// Configuration for automatic bidirectional Markdown note syncing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct NoteSyncConfig {
    /// Top-level library folder name (default: `"读书笔记"`).
    pub notes_root_dir: String,
    /// Whether to remove empty chapter headings when their last synced callout is deleted.
    #[serde(default)]
    pub prune_empty_chapters: bool,
    /// Debounce interval (milliseconds) for forward sync after reader edits.
    #[serde(default = "default_debounce_ms")]
    pub debounce_ms: u64,
}

fn default_debounce_ms() -> u64 { 300 }

impl Default for NoteSyncConfig {
    fn default() -> Self {
        Self {
            notes_root_dir: DEFAULT_NOTES_ROOT_DIR.into(),
            prune_empty_chapters: false,
            debounce_ms: default_debounce_ms(),
        }
    }
}

/// One parsed `> [!quote]` annotation callout found in a reading-note Markdown file.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ParsedCalloutNote {
    pub link: NoteLink,
    #[serde(default)]
    pub quote: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub chapter_title: Option<String>,
    /// Start..end UTF-8 byte offsets of the callout block in the source Markdown.
    pub byte_range: (usize, usize),
}

/// Structured result of parsing an existing reading-note `.md` file.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedMarkdownNote {
    #[serde(default)]
    pub book_id: Option<BookId>,
    #[serde(default)]
    pub frontmatter: String,
    #[serde(default)]
    pub callouts: Vec<ParsedCalloutNote>,
    #[serde(default)]
    pub file_sha256: String,
}

/// One two-sided edit conflict preserved non-destructively during reverse sync.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SyncConflictItem {
    pub ann_id: String,
    pub summary: String,
}

/// Summary returned by forward (`push_to_markdown`) and reverse (`pull_from_markdown`) sync.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncOutcome {
    pub note_path: PathBuf,
    #[serde(default)]
    pub skipped_unchanged: bool,
    #[serde(default)]
    pub added: usize,
    #[serde(default)]
    pub updated: usize,
    #[serde(default)]
    pub removed: usize,
    #[serde(default)]
    pub pulled_from_disk: usize,
    #[serde(default)]
    pub conflicts: Vec<SyncConflictItem>,
}

/// Bidirectional Markdown reading-note sync engine (skeleton; Agent B implements).
pub struct NoteSyncEngine<F: BookFs> {
    fs: F,
    library_root: PathBuf,
    config: NoteSyncConfig,
}

impl<F: BookFs> NoteSyncEngine<F> {
    pub fn new(fs: F, library_root: PathBuf, config: NoteSyncConfig) -> Self {
        Self { fs, library_root, config }
    }

    pub fn fs(&self) -> &F { &self.fs }
    pub fn library_root(&self) -> &Path { &self.library_root }
    pub fn config(&self) -> &NoteSyncConfig { &self.config }
    pub fn set_config(&mut self, config: NoteSyncConfig) { self.config = config; }

    /// Compute the default library-relative note path:
    /// `<notes_root_dir>/<book_title>/<book_title> · 读书笔记.md`.
    pub fn default_note_rel_path(&self, book_title: &str) -> PathBuf {
        let folder = sanitize_title_component(book_title);
        PathBuf::from(&self.config.notes_root_dir)
            .join(&folder)
            .join(format!("{folder} · 读书笔记.md"))
    }

    /// Forward sync: project reader annotations into the book's Markdown reading note
    /// while preserving all user-authored text outside synced callout blocks.
    pub fn push_to_markdown(
        &self,
        _meta: &BookMeta,
        _sidecar: &BookSidecarMeta,
        _epub_rel_path: &str,
        _annotations: &[Annotation],
        _baseline: &mut NoteSyncBaseline,
    ) -> Result<SyncOutcome> {
        Err(ReaderError::Unsupported("NoteSyncEngine::push_to_markdown is reserved for Agent B".into()))
    }

    /// Reverse sync: pull user edits/deletions from the on-disk `.md` note back into
    /// sidecar annotations, skipping if the file hash matches `last_written_file_hash`.
    pub fn pull_from_markdown(
        &self,
        _note_rel_path: &Path,
        _annotations: &mut Vec<Annotation>,
        _baseline: &mut NoteSyncBaseline,
        _now: i64,
    ) -> Result<SyncOutcome> {
        Err(ReaderError::Unsupported("NoteSyncEngine::pull_from_markdown is reserved for Agent B".into()))
    }

    /// Parse frontmatter and all synced `quiet://book/...` callouts from Markdown text.
    pub fn parse_markdown_note(&self, _content: &str) -> Result<ParsedMarkdownNote> {
        Err(ReaderError::Unsupported("NoteSyncEngine::parse_markdown_note is reserved for Agent B".into()))
    }

    /// Render a single [`Annotation`] into its canonical Quiet Markdown callout block.
    pub fn format_annotation_callout(_ann: &Annotation) -> Result<String> {
        Err(ReaderError::Unsupported("NoteSyncEngine::format_annotation_callout is reserved for Agent B".into()))
    }
}

fn sanitize_title_component(title: &str) -> String {
    let cleaned: String = title
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => '_',
            c if c.is_control() => ' ',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() { "未命名书籍".into() } else { trimmed.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::MemBookFs;

    #[test]
    fn default_config_and_note_path() {
        let cfg = NoteSyncConfig::default();
        assert_eq!(cfg.notes_root_dir, "读书笔记");
        let engine = NoteSyncEngine::new(MemBookFs::new(), PathBuf::from("/lib"), cfg);
        assert_eq!(
            engine.default_note_rel_path("置身事内"),
            PathBuf::from("读书笔记/置身事内/置身事内 · 读书笔记.md")
        );
        assert_eq!(
            engine.default_note_rel_path("A/B:C"),
            PathBuf::from("读书笔记/A_B_C/A_B_C · 读书笔记.md")
        );
    }
}
