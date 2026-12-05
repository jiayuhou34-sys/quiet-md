//! Headless command / event protocol, error taxonomy, and read-only UI snapshot.
//!
//! Designed for both GPUI desktop/mobile views and future UniFFI / JSON-RPC bridges.

use crate::anchor::TextAnchor;
use crate::annotation::{Annotation, BookProgress};
use crate::model::{BookChapter, BookId, BookMeta, HighlightColor, SpineItem, TocItem, TypographyConfig, ViewMode};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use thiserror::Error;

/// Unified error type for all `quiet_reader` operations.
#[derive(Debug, Error)]
pub enum ReaderError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("EPUB parse error: {0}")]
    EpubParse(String),
    #[error("invalid text anchor: {0}")]
    InvalidAnchor(String),
    #[error("annotation not found: {0}")]
    AnnotationNotFound(String),
    #[error("no book is currently open")]
    BookNotOpen,
    #[error("spine index {index} out of bounds (book has {count} spine items)")]
    SpineOutOfBounds { index: usize, count: usize },
    #[error("sync conflict on annotation {ann_id}: {reason}")]
    SyncConflict { ann_id: String, reason: String },
    #[error("note sync error: {0}")]
    NoteSync(String),
    #[error("sidecar store error: {0}")]
    Store(String),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("not yet implemented: {0}")]
    Unsupported(String),
}

pub type Result<T> = std::result::Result<T, ReaderError>;

/// Commands dispatched from UI or host adapters into [`crate::engine::ReaderEngine`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ReaderCommand {
    OpenBook { path: PathBuf },
    GoToSpine(usize),
    GoToAnchor(TextAnchor),
    GoToAnnotation(String),
    SetViewMode(ViewMode),
    SetTypography(TypographyConfig),
    CreateHighlight { anchor: TextAnchor, color: HighlightColor, note: String },
    UpdateAnnotation { id: String, note: Option<String>, color: Option<HighlightColor> },
    DeleteAnnotation { id: String },
    RestoreAnnotation { id: String },
    SyncNotesNow,
    PullNotesFromDisk,
}

/// Events emitted by [`crate::engine::ReaderEngine`] in response to commands or background sync.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ReaderEvent {
    BookOpened {
        book_id: BookId,
        meta: BookMeta,
        toc: Vec<TocItem>,
        spine: Vec<SpineItem>,
        progress: Option<BookProgress>,
    },
    ChapterLoaded {
        spine: usize,
        #[serde(with = "arc_serde")]
        chapter: Arc<BookChapter>,
    },
    PositionChanged {
        progress: BookProgress,
    },
    AnnotationsChanged {
        spine: usize,
        list: Vec<Annotation>,
    },
    NoteSynced {
        note_path: PathBuf,
        added: usize,
        updated: usize,
        removed: usize,
    },
    OpenNoteAt {
        note_path: PathBuf,
        ann_id: String,
    },
    ConflictDetected {
        ann_id: String,
        summary: String,
    },
    Toast(String),
}

/// Read-only view model snapshot subscribed to by desktop and mobile UI layers.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ReaderSnapshot {
    pub book_id: Option<BookId>,
    pub book_path: Option<PathBuf>,
    pub meta: Option<BookMeta>,
    #[serde(default)]
    pub toc: Vec<TocItem>,
    #[serde(default)]
    pub spine: Vec<SpineItem>,
    #[serde(default)]
    pub current_spine: usize,
    #[serde(with = "opt_arc_serde", default)]
    pub current_chapter: Option<Arc<BookChapter>>,
    #[serde(default)]
    pub progress: Option<BookProgress>,
    #[serde(default)]
    pub view_mode: ViewMode,
    #[serde(default)]
    pub typography: TypographyConfig,
    #[serde(default)]
    pub annotations: Vec<Annotation>,
    #[serde(default)]
    pub note_path: Option<PathBuf>,
}

mod arc_serde {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::sync::Arc;

    pub fn serialize<T: Serialize, S: Serializer>(value: &Arc<T>, serializer: S) -> Result<S::Ok, S::Error> {
        value.as_ref().serialize(serializer)
    }

    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<T>, D::Error> {
        T::deserialize(deserializer).map(Arc::new)
    }
}

mod opt_arc_serde {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::sync::Arc;

    pub fn serialize<T: Serialize, S: Serializer>(value: &Option<Arc<T>>, serializer: S) -> Result<S::Ok, S::Error> {
        match value {
            Some(v) => serializer.serialize_some(v.as_ref()),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Arc<T>>, D::Error> {
        Option::<T>::deserialize(deserializer).map(|opt| opt.map(Arc::new))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_commands_serde_roundtrip() {
        let anchor = TextAnchor {
            spine_href: "OEBPS/ch01.xhtml".into(),
            start_block: 1,
            start_utf8: 0,
            end_block: 1,
            end_utf8: 6,
            exact_quote: "摘录".into(),
            ..Default::default()
        };
        let cmds = vec![
            ReaderCommand::OpenBook { path: PathBuf::from("书架/置身事内.epub") },
            ReaderCommand::GoToSpine(3),
            ReaderCommand::GoToAnchor(anchor.clone()),
            ReaderCommand::GoToAnnotation("a1b2c3d4".into()),
            ReaderCommand::SetViewMode(ViewMode::Paged),
            ReaderCommand::SetTypography(TypographyConfig::default()),
            ReaderCommand::CreateHighlight { anchor, color: HighlightColor::Blue, note: "批注".into() },
            ReaderCommand::UpdateAnnotation { id: "a1b2c3d4".into(), note: Some("新批注".into()), color: Some(HighlightColor::Purple) },
            ReaderCommand::DeleteAnnotation { id: "a1b2c3d4".into() },
            ReaderCommand::RestoreAnnotation { id: "a1b2c3d4".into() },
            ReaderCommand::SyncNotesNow,
            ReaderCommand::PullNotesFromDisk,
        ];
        for cmd in cmds {
            let json = serde_json::to_string(&cmd).unwrap();
            assert_eq!(serde_json::from_str::<ReaderCommand>(&json).unwrap(), cmd);
        }
    }

    #[test]
    fn reader_events_and_snapshot_serde_roundtrip() {
        let chapter = Arc::new(BookChapter {
            spine_index: 0,
            href: "OEBPS/ch01.xhtml".into(),
            title: "第一章".into(),
            blocks: vec![],
            footnotes: Default::default(),
        });
        let events = vec![
            ReaderEvent::BookOpened {
                book_id: BookId::new("bk_01j9x7k2"),
                meta: BookMeta { title: "置身事内".into(), authors: vec!["兰小欢".into()], spine_count: 10, ..Default::default() },
                toc: vec![],
                spine: vec![],
                progress: None,
            },
            ReaderEvent::ChapterLoaded { spine: 0, chapter: Arc::clone(&chapter) },
            ReaderEvent::PositionChanged { progress: BookProgress { spine_index: 0, fraction: 0.25, updated_at: 100, ..Default::default() } },
            ReaderEvent::AnnotationsChanged { spine: 0, list: vec![] },
            ReaderEvent::NoteSynced { note_path: PathBuf::from("读书笔记/置身事内/置身事内 · 读书笔记.md"), added: 1, updated: 0, removed: 0 },
            ReaderEvent::OpenNoteAt { note_path: PathBuf::from("读书笔记/置身事内/置身事内 · 读书笔记.md"), ann_id: "a1b2c3d4".into() },
            ReaderEvent::ConflictDetected { ann_id: "a1b2c3d4".into(), summary: "both sides changed".into() },
            ReaderEvent::Toast("已同步".into()),
        ];
        for ev in events {
            let json = serde_json::to_string(&ev).unwrap();
            assert_eq!(serde_json::from_str::<ReaderEvent>(&json).unwrap(), ev);
        }

        let snap = ReaderSnapshot {
            book_id: Some(BookId::new("bk_01j9x7k2")),
            current_chapter: Some(chapter),
            view_mode: ViewMode::Paged,
            ..Default::default()
        };
        let sjson = serde_json::to_string(&snap).unwrap();
        assert_eq!(serde_json::from_str::<ReaderSnapshot>(&sjson).unwrap(), snap);
    }
}
