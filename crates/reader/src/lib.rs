//! Headless EPUB reader engine for Quiet.md: EPUB parsing, XHTML-to-block model,
//! viewport-independent semantic anchors, sidecar annotation storage, and
//! bidirectional Markdown reading-note synchronization.
//!
//! Free of GPUI and `fdl_core` so desktop, mobile, WASM, and UniFFI hosts share
//! one core engine.

#![cfg_attr(target_family = "wasm", deny(clippy::disallowed_methods))]

pub mod anchor;
pub mod annotation;
pub mod api;
pub mod engine;
pub mod epub;
pub mod fs;
pub mod model;
pub mod note_sync;
pub mod store;
pub mod xhtml;

pub use anchor::{AnchorMatch, ResolvedRange, TextAnchor, resolve_anchor};
pub use annotation::{
    Annotation, AnnotationSyncRecord, BookIndexEntry, BookProgress, BookSidecarMeta,
    DeviceAnnotations, NOTE_LINK_SCHEME, NoteLink, NoteSyncBaseline,
};
pub use api::{ReaderCommand, ReaderError, ReaderEvent, ReaderSnapshot, Result};
pub use engine::ReaderEngine;
pub use epub::{
    ChapterCache, CoverImage, DEFAULT_CHAPTER_CACHE_CAPACITY, EpubBook, EpubReader, LruChapterCache,
    extract_cover, sniff_image_media_type,
};
pub use fs::{BookFs, MemBookFs, StdBookFs};
pub use model::{
    BlockKind, BookBlock, BookChapter, BookId, BookMeta, HighlightColor, InlineLink, InlineSpan,
    ReaderChromeMode, SpineItem, TableBlock, TableCell, TableRow, TextAlign, TextMarks, TocItem,
    TypographyConfig, ViewMode,
};
pub use note_sync::{
    DEFAULT_NOTES_ROOT_DIR, NoteSyncConfig, NoteSyncEngine, ParsedCalloutNote, ParsedMarkdownNote,
    SyncConflictItem, SyncOutcome,
};
pub use store::{FINGERPRINT_HEAD_BYTES, ReaderStore, SIDECAR_DIR, compute_head_sha256};
pub use xhtml::{XhtmlParseOptions, parse_xhtml_to_blocks, parse_xhtml_with_options};
