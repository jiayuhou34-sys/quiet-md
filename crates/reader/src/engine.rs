//! Headless reader state machine wiring `epub`, `xhtml`, `anchor`, `store`,
//! and `note_sync` behind a single [`ReaderCommand`] / [`ReaderEvent`] boundary.

use crate::api::{ReaderCommand, ReaderError, ReaderEvent, ReaderSnapshot, Result};
use crate::epub::EpubReader;
use crate::fs::BookFs;
use crate::model::BookId;
use crate::note_sync::{NoteSyncConfig, NoteSyncEngine};
use crate::store::ReaderStore;
use std::path::PathBuf;
use std::sync::Arc;

/// Platform-neutral, headless EPUB reader controller.
pub struct ReaderEngine<F: BookFs> {
    fs: Arc<F>,
    store: ReaderStore<Arc<F>>,
    note_sync: NoteSyncEngine<Arc<F>>,
    book: Option<Box<dyn EpubReader>>,
    snapshot: ReaderSnapshot,
}

impl<F: BookFs> ReaderEngine<F> {
    pub fn new(fs: F, library_root: PathBuf, device_id: impl Into<String>, sync_config: NoteSyncConfig) -> Self {
        let fs = Arc::new(fs);
        let store = ReaderStore::new(Arc::clone(&fs), library_root.clone(), device_id);
        let note_sync = NoteSyncEngine::new(Arc::clone(&fs), library_root, sync_config);
        Self { fs, store, note_sync, book: None, snapshot: ReaderSnapshot::default() }
    }

    pub fn fs(&self) -> &Arc<F> { &self.fs }
    pub fn store(&self) -> &ReaderStore<Arc<F>> { &self.store }
    pub fn note_sync(&self) -> &NoteSyncEngine<Arc<F>> { &self.note_sync }
    pub fn note_sync_mut(&mut self) -> &mut NoteSyncEngine<Arc<F>> { &mut self.note_sync }
    pub fn snapshot(&self) -> &ReaderSnapshot { &self.snapshot }
    pub fn book(&self) -> Option<&dyn EpubReader> { self.book.as_deref() }

    /// Inject an already-opened [`EpubReader`] (used by tests and Agent A/C integration).
    pub fn attach_book(&mut self, book_id: BookId, path: PathBuf, book: Box<dyn EpubReader>) -> Vec<ReaderEvent> {
        let meta = book.meta().clone();
        let toc = book.toc().to_vec();
        let spine = book.spine().to_vec();
        self.snapshot.book_id = Some(book_id.clone());
        self.snapshot.book_path = Some(path);
        self.snapshot.meta = Some(meta.clone());
        self.snapshot.toc = toc.clone();
        self.snapshot.spine = spine.clone();
        self.snapshot.current_spine = 0;
        self.snapshot.current_chapter = None;
        self.book = Some(book);
        vec![ReaderEvent::BookOpened {
            book_id,
            meta,
            toc,
            spine,
            progress: self.snapshot.progress.clone(),
        }]
    }

    /// Execute one [`ReaderCommand`] and return all resulting [`ReaderEvent`]s.
    ///
    /// Phase 0 handles pure view-state commands (`SetViewMode`, `SetTypography`)
    /// directly and reserves book/store/sync command flows for Agents A and B.
    pub fn dispatch(&mut self, cmd: ReaderCommand) -> Result<Vec<ReaderEvent>> {
        match cmd {
            ReaderCommand::SetViewMode(mode) => {
                self.snapshot.view_mode = mode;
                Ok(vec![])
            }
            ReaderCommand::SetTypography(typography) => {
                self.snapshot.typography = typography;
                Ok(vec![])
            }
            ReaderCommand::OpenBook { .. } => {
                Err(ReaderError::Unsupported("OpenBook wiring awaits Agent A/B implementations".into()))
            }
            ReaderCommand::GoToSpine(_)
            | ReaderCommand::GoToAnchor(_)
            | ReaderCommand::GoToAnnotation(_) => {
                if self.book.is_none() { return Err(ReaderError::BookNotOpen); }
                Err(ReaderError::Unsupported("navigation commands await Agent A chapter loading".into()))
            }
            ReaderCommand::CreateHighlight { .. }
            | ReaderCommand::UpdateAnnotation { .. }
            | ReaderCommand::DeleteAnnotation { .. }
            | ReaderCommand::RestoreAnnotation { .. } => {
                if self.snapshot.book_id.is_none() { return Err(ReaderError::BookNotOpen); }
                Err(ReaderError::Unsupported("annotation mutations await Agent B store wiring".into()))
            }
            ReaderCommand::SyncNotesNow | ReaderCommand::PullNotesFromDisk => {
                if self.snapshot.book_id.is_none() { return Err(ReaderError::BookNotOpen); }
                Err(ReaderError::Unsupported("note sync commands await Agent B note_sync wiring".into()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::MemBookFs;
    use crate::model::{TypographyConfig, ViewMode};

    #[test]
    fn engine_updates_view_mode_and_typography_in_snapshot() {
        let mut engine = ReaderEngine::new(MemBookFs::new(), PathBuf::from("/lib"), "dev-1", NoteSyncConfig::default());
        assert_eq!(engine.snapshot().view_mode, ViewMode::Scroll);
        engine.dispatch(ReaderCommand::SetViewMode(ViewMode::Paged)).unwrap();
        assert_eq!(engine.snapshot().view_mode, ViewMode::Paged);

        let typo = TypographyConfig { font_size: 19.0, text_indent: 2.0, ..Default::default() };
        engine.dispatch(ReaderCommand::SetTypography(typo.clone())).unwrap();
        assert_eq!(engine.snapshot().typography, typo);

        assert!(matches!(engine.dispatch(ReaderCommand::GoToSpine(0)), Err(ReaderError::BookNotOpen)));
    }
}
