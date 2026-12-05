//! Headless reader state machine wiring `epub`, `xhtml`, `anchor`, `store`,
//! and `note_sync` behind a single [`ReaderCommand`] / [`ReaderEvent`] boundary.

use crate::anchor::{TextAnchor, build_anchor, resolve_anchor};
use crate::annotation::{Annotation, BookProgress, BookSidecarMeta, NoteSyncBaseline};
use crate::api::{ReaderCommand, ReaderError, ReaderEvent, ReaderSnapshot, Result};
use crate::epub::{EpubBook, EpubReader};
use crate::fs::BookFs;
use crate::model::{BookId, HighlightColor, TocItem};
use crate::note_sync::{NoteSyncConfig, NoteSyncEngine, SyncOutcome};
use crate::store::{FINGERPRINT_HEAD_BYTES, ReaderStore, compute_head_sha256};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use web_time::{SystemTime, UNIX_EPOCH};

/// Platform-neutral, headless EPUB reader controller.
pub struct ReaderEngine<F: BookFs> {
    fs: Arc<F>,
    store: ReaderStore<Arc<F>>,
    note_sync: NoteSyncEngine<Arc<F>>,
    book: Option<Box<dyn EpubReader>>,
    snapshot: ReaderSnapshot,
    sidecar: Option<BookSidecarMeta>,
    baseline: Option<NoteSyncBaseline>,
    epub_rel_path: Option<String>,
    last_timestamp: i64,
}

impl<F: BookFs> ReaderEngine<F> {
    pub fn new(fs: F, library_root: PathBuf, device_id: impl Into<String>, sync_config: NoteSyncConfig) -> Self {
        let fs = Arc::new(fs);
        let store = ReaderStore::new(Arc::clone(&fs), library_root.clone(), device_id);
        let note_sync = NoteSyncEngine::new(Arc::clone(&fs), library_root, sync_config);
        Self {
            fs,
            store,
            note_sync,
            book: None,
            snapshot: ReaderSnapshot::default(),
            sidecar: None,
            baseline: None,
            epub_rel_path: None,
            last_timestamp: 0,
        }
    }

    pub fn fs(&self) -> &Arc<F> { &self.fs }
    pub fn store(&self) -> &ReaderStore<Arc<F>> { &self.store }
    pub fn note_sync(&self) -> &NoteSyncEngine<Arc<F>> { &self.note_sync }
    pub fn note_sync_mut(&mut self) -> &mut NoteSyncEngine<Arc<F>> { &mut self.note_sync }
    pub fn snapshot(&self) -> &ReaderSnapshot { &self.snapshot }
    pub fn book(&self) -> Option<&dyn EpubReader> { self.book.as_deref() }

    /// Read an internal EPUB resource (images, stylesheets, etc.) from the open book.
    pub fn read_resource(&self, href: &str) -> Result<Vec<u8>> {
        self.book.as_deref().ok_or(ReaderError::BookNotOpen)?.read_resource(href)
    }

    /// Read the cover image bytes of the currently open book, if present.
    pub fn cover_bytes(&self) -> Result<Option<Vec<u8>>> {
        self.book.as_deref().ok_or(ReaderError::BookNotOpen)?.cover_bytes()
    }

    /// Library-relative path of the current book's synced Markdown reading note, if known.
    pub fn current_note_rel_path(&self) -> Option<PathBuf> {
        self.snapshot.note_path.clone()
    }

    /// Inject an already-opened [`EpubReader`] (used by tests and Agent A/C integration).
    pub fn attach_book(&mut self, book_id: BookId, path: PathBuf, book: Box<dyn EpubReader>) -> Vec<ReaderEvent> {
        let meta = book.meta().clone();
        let toc = book.toc().to_vec();
        let spine = book.spine().to_vec();
        let (_, epub_rel_path) = self.resolve_book_paths(&path);
        let baseline = self.store.load_sync_baseline(&book_id).ok().flatten()
            .unwrap_or_else(|| NoteSyncBaseline { book_id: book_id.clone(), ..Default::default() });
        let all_annotations = self.store.load_annotations(&book_id).unwrap_or_default();
        let sidecar = self.store.load_meta(&book_id).ok().flatten().unwrap_or_else(|| BookSidecarMeta {
            book_id: book_id.clone(),
            title: meta.title.clone(),
            authors: meta.authors.clone(),
            cover_hash: None,
            progress: self.snapshot.progress.clone(),
            view_mode: self.snapshot.view_mode,
            typography: self.snapshot.typography.clone(),
            updated_at: 0,
        });
        self.observe_timestamps(&sidecar, &baseline, &all_annotations);
        let note_path = (!baseline.note_rel_path.is_empty()).then(|| PathBuf::from(&baseline.note_rel_path));
        self.snapshot.book_id = Some(book_id.clone());
        self.snapshot.book_path = Some(path);
        self.snapshot.meta = Some(meta.clone());
        self.snapshot.toc = toc.clone();
        self.snapshot.spine = spine.clone();
        self.snapshot.current_spine = 0;
        self.snapshot.current_chapter = None;
        self.snapshot.annotations = active_annotations(&all_annotations);
        self.snapshot.note_path = note_path;
        self.sidecar = Some(sidecar);
        self.baseline = Some(baseline);
        self.epub_rel_path = Some(epub_rel_path);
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
    pub fn dispatch(&mut self, cmd: ReaderCommand) -> Result<Vec<ReaderEvent>> {
        match cmd {
            ReaderCommand::OpenBook { path } => self.open_book(path),
            ReaderCommand::GoToSpine(index) => self.go_to_spine(index),
            ReaderCommand::GoToAnchor(anchor) => self.go_to_anchor(anchor),
            ReaderCommand::GoToAnnotation(ann_id) => self.go_to_annotation(ann_id),
            ReaderCommand::SetViewMode(mode) => {
                self.snapshot.view_mode = mode;
                if let Some(mut sidecar) = self.sidecar.clone() {
                    sidecar.view_mode = mode;
                    sidecar.updated_at = self.next_now_ms();
                    self.store.save_meta(&sidecar)?;
                    self.sidecar = Some(sidecar);
                }
                Ok(vec![])
            }
            ReaderCommand::SetTypography(typography) => {
                self.snapshot.typography = typography.clone();
                if let Some(mut sidecar) = self.sidecar.clone() {
                    sidecar.typography = typography;
                    sidecar.updated_at = self.next_now_ms();
                    self.store.save_meta(&sidecar)?;
                    self.sidecar = Some(sidecar);
                }
                Ok(vec![])
            }
            ReaderCommand::CreateHighlight { anchor, color, note } => self.create_highlight(anchor, color, note),
            ReaderCommand::UpdateAnnotation { id, note, color } => self.update_annotation(id, note, color),
            ReaderCommand::DeleteAnnotation { id } => self.delete_annotation(id),
            ReaderCommand::RestoreAnnotation { id } => self.restore_annotation(id),
            ReaderCommand::SyncNotesNow => self.sync_notes_now(),
            ReaderCommand::PullNotesFromDisk => self.pull_notes_from_disk(),
        }
    }

    fn open_book(&mut self, path: PathBuf) -> Result<Vec<ReaderEvent>> {
        let (abs_path, epub_rel_path) = self.resolve_book_paths(&path);
        let bytes = self.fs.read(&abs_path)?;
        let file_size = bytes.len() as u64;
        let head = bytes[..bytes.len().min(FINGERPRINT_HEAD_BYTES)].to_vec();
        let mut epub = EpubBook::open_bytes(bytes)?;

        let meta = epub.meta().clone();
        let toc = epub.toc().to_vec();
        let spine = epub.spine().to_vec();
        let fallback_title = Path::new(&epub_rel_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("未命名书籍");
        let title = if meta.title.trim().is_empty() { fallback_title } else { meta.title.as_str() };

        let index_entry = self.store.register_or_find_book(&epub_rel_path, &head, file_size, title)?;
        let book_id = index_entry.book_id.clone();

        let mut sidecar = self.store.load_meta(&book_id)?.unwrap_or_else(|| BookSidecarMeta {
            book_id: book_id.clone(),
            title: title.into(),
            authors: meta.authors.clone(),
            cover_hash: None,
            progress: None,
            view_mode: self.snapshot.view_mode,
            typography: self.snapshot.typography.clone(),
            updated_at: 0,
        });
        sidecar.book_id = book_id.clone();
        if !meta.title.trim().is_empty() {
            sidecar.title = meta.title.clone();
        } else if sidecar.title.trim().is_empty() {
            sidecar.title = title.into();
        }
        if !meta.authors.is_empty() {
            sidecar.authors = meta.authors.clone();
        }
        if sidecar.cover_hash.is_none()
            && let Ok(Some(cover)) = epub.cover_bytes()
        {
            sidecar.cover_hash = Some(compute_head_sha256(&cover));
        }

        let all_annotations = self.store.load_annotations(&book_id)?;
        let baseline = self.store.load_sync_baseline(&book_id)?.unwrap_or_else(|| NoteSyncBaseline {
            book_id: book_id.clone(),
            ..Default::default()
        });
        self.observe_timestamps(&sidecar, &baseline, &all_annotations);

        sidecar.updated_at = self.next_now_ms();
        self.store.save_meta(&sidecar)?;

        let note_rel_path = (!baseline.note_rel_path.is_empty())
            .then(|| PathBuf::from(&baseline.note_rel_path))
            .or_else(|| index_entry.note_rel_path.as_deref().filter(|s| !s.is_empty()).map(PathBuf::from));

        let initial_spine = sidecar
            .progress
            .as_ref()
            .map(|p| p.spine_index)
            .filter(|&i| i < spine.len())
            .unwrap_or(0);
        let initial_chapter = if spine.is_empty() { None } else { Some(epub.load_chapter(initial_spine)?) };

        self.book = Some(Box::new(epub));
        self.sidecar = Some(sidecar.clone());
        self.baseline = Some(baseline);
        self.epub_rel_path = Some(epub_rel_path.clone());
        self.snapshot = ReaderSnapshot {
            book_id: Some(book_id.clone()),
            book_path: Some(PathBuf::from(&epub_rel_path)),
            meta: Some(meta.clone()),
            toc: toc.clone(),
            spine: spine.clone(),
            current_spine: initial_spine,
            current_chapter: initial_chapter.clone(),
            progress: sidecar.progress.clone(),
            view_mode: sidecar.view_mode,
            typography: sidecar.typography.clone(),
            annotations: active_annotations(&all_annotations),
            note_path: note_rel_path.clone(),
        };

        let mut pull_extra_events = Vec::new();
        if let Some(note_rel) = note_rel_path
            && self.fs.exists(&self.abs_library_path(&note_rel))
        {
            let pulled = self.pull_notes_internal(true)?;
            for ev in pulled {
                if !matches!(ev, ReaderEvent::AnnotationsChanged { .. }) {
                    pull_extra_events.push(ev);
                }
            }
        }

        let mut events = Vec::new();
        events.push(ReaderEvent::BookOpened {
            book_id,
            meta,
            toc,
            spine,
            progress: self.snapshot.progress.clone(),
        });
        if let Some(chapter) = initial_chapter {
            events.push(ReaderEvent::ChapterLoaded { spine: initial_spine, chapter });
        }
        events.push(ReaderEvent::AnnotationsChanged {
            spine: initial_spine,
            list: self.annotations_for_spine(initial_spine),
        });
        events.extend(pull_extra_events);
        Ok(events)
    }

    fn go_to_spine(&mut self, index: usize) -> Result<Vec<ReaderEvent>> {
        if self.book.is_none() {
            return Err(ReaderError::BookNotOpen);
        }
        let count = self.snapshot.spine.len();
        if index >= count {
            return Err(ReaderError::SpineOutOfBounds { index, count });
        }
        let chapter = self.book.as_mut().ok_or(ReaderError::BookNotOpen)?.load_chapter(index)?;
        let now = self.next_now_ms();
        let progress = BookProgress {
            anchor: TextAnchor {
                spine_href: chapter.href.clone(),
                start_block: 0,
                start_utf8: 0,
                end_block: 0,
                end_utf8: 0,
                ..Default::default()
            },
            spine_index: index,
            fraction: ((index + 1) as f32 / count as f32).clamp(0.0, 1.0),
            updated_at: now,
        };

        self.snapshot.current_spine = index;
        self.snapshot.current_chapter = Some(Arc::clone(&chapter));
        self.snapshot.progress = Some(progress.clone());
        self.persist_progress(&progress)?;

        Ok(vec![
            ReaderEvent::ChapterLoaded { spine: index, chapter },
            ReaderEvent::PositionChanged { progress },
            ReaderEvent::AnnotationsChanged { spine: index, list: self.annotations_for_spine(index) },
        ])
    }

    fn go_to_anchor(&mut self, anchor: TextAnchor) -> Result<Vec<ReaderEvent>> {
        if self.book.is_none() {
            return Err(ReaderError::BookNotOpen);
        }
        let target_spine = if anchor.spine_href.is_empty() {
            if self.snapshot.current_spine < self.snapshot.spine.len() {
                self.snapshot.current_spine
            } else {
                return Err(ReaderError::InvalidAnchor("empty spine_href with no valid current spine".into()));
            }
        } else {
            self.find_spine_by_href(&anchor.spine_href)
                .ok_or_else(|| ReaderError::InvalidAnchor(format!("spine href {:?} not found", anchor.spine_href)))?
        };

        let switched = self.snapshot.current_chapter.as_ref().is_none_or(|ch| ch.spine_index != target_spine);
        let chapter = if switched {
            let loaded = self.book.as_mut().ok_or(ReaderError::BookNotOpen)?.load_chapter(target_spine)?;
            self.snapshot.current_spine = target_spine;
            self.snapshot.current_chapter = Some(Arc::clone(&loaded));
            loaded
        } else {
            Arc::clone(self.snapshot.current_chapter.as_ref().ok_or(ReaderError::BookNotOpen)?)
        };

        let mut healed = anchor;
        if healed.spine_href.is_empty() {
            healed.spine_href = chapter.href.clone();
        }
        if let Some(resolved) = resolve_anchor(&chapter, &healed) {
            healed.start_block = resolved.start_block;
            healed.start_utf8 = resolved.start_utf8;
            healed.end_block = resolved.end_block;
            healed.end_utf8 = resolved.end_utf8;
        }

        let spine_count = self.snapshot.spine.len().max(1);
        let block_fraction = if chapter.blocks.is_empty() {
            1.0
        } else {
            ((healed.start_block + 1).min(chapter.blocks.len()) as f32) / (chapter.blocks.len() as f32)
        };
        let fraction = ((target_spine as f32 + block_fraction) / spine_count as f32).clamp(0.0, 1.0);
        let now = self.next_now_ms();
        let progress = BookProgress { anchor: healed, spine_index: target_spine, fraction, updated_at: now };

        self.snapshot.progress = Some(progress.clone());
        self.persist_progress(&progress)?;

        let mut events = Vec::new();
        if switched {
            events.push(ReaderEvent::ChapterLoaded { spine: target_spine, chapter });
        }
        events.push(ReaderEvent::PositionChanged { progress });
        if switched {
            events.push(ReaderEvent::AnnotationsChanged {
                spine: target_spine,
                list: self.annotations_for_spine(target_spine),
            });
        }
        Ok(events)
    }

    fn go_to_annotation(&mut self, ann_id: String) -> Result<Vec<ReaderEvent>> {
        if self.book.is_none() || self.snapshot.book_id.is_none() {
            return Err(ReaderError::BookNotOpen);
        }
        let ann = self
            .snapshot
            .annotations
            .iter()
            .find(|a| a.id == ann_id && !a.deleted)
            .cloned()
            .ok_or(ReaderError::AnnotationNotFound(ann_id))?;
        let mut anchor = ann.anchor;
        if anchor.spine_href.is_empty()
            && let Some(item) = self.snapshot.spine.get(ann.spine_order)
        {
            anchor.spine_href = item.href.clone();
        }
        self.go_to_anchor(anchor)
    }

    fn create_highlight(&mut self, mut anchor: TextAnchor, color: HighlightColor, note: String) -> Result<Vec<ReaderEvent>> {
        let book_id = self.snapshot.book_id.clone().ok_or(ReaderError::BookNotOpen)?;
        let spine_order = if anchor.spine_href.is_empty() {
            let idx = self.snapshot.current_spine;
            if let Some(item) = self.snapshot.spine.get(idx) {
                anchor.spine_href = item.href.clone();
            } else if let Some(ch) = &self.snapshot.current_chapter {
                anchor.spine_href = ch.href.clone();
            }
            idx
        } else {
            self.find_spine_by_href(&anchor.spine_href).unwrap_or(self.snapshot.current_spine)
        };

        if anchor.exact_quote.is_empty()
            && let Some(ch) = &self.snapshot.current_chapter
            && ch.spine_index == spine_order
            && let Some(built) = build_anchor(ch, anchor.start_block, anchor.start_utf8, anchor.end_block, anchor.end_utf8)
        {
            anchor = built;
        }

        let chapter_title = self.chapter_title_for_spine(spine_order, &anchor.spine_href);
        let existing = self.store.load_annotations(&book_id)?;
        self.observe_annotations_timestamps(&existing);
        let id = generate_unique_ann_id(&existing);
        let now = self.next_now_ms();
        let quote = anchor.exact_quote.clone();
        let annotation = Annotation {
            id,
            book_id: book_id.clone(),
            anchor,
            chapter_title,
            spine_order,
            color,
            quote,
            note,
            tags: vec![],
            created_at: now,
            updated_at: now,
            note_updated_at: now,
            deleted: false,
        };

        let all_annotations = self.store.upsert_annotation(annotation)?;
        self.snapshot.annotations = active_annotations(&all_annotations);
        let outcome = self.push_notes(&all_annotations)?;
        Ok(vec![
            ReaderEvent::AnnotationsChanged {
                spine: spine_order,
                list: self.annotations_for_spine(spine_order),
            },
            note_synced_event(outcome),
        ])
    }

    fn update_annotation(&mut self, id: String, note: Option<String>, color: Option<HighlightColor>) -> Result<Vec<ReaderEvent>> {
        let book_id = self.snapshot.book_id.clone().ok_or(ReaderError::BookNotOpen)?;
        let existing = self.store.load_annotations(&book_id)?;
        self.observe_annotations_timestamps(&existing);
        let mut ann = existing
            .into_iter()
            .find(|a| a.id == id && !a.deleted)
            .ok_or(ReaderError::AnnotationNotFound(id))?;
        let now = self.next_now_ms();
        if let Some(new_note) = note
            && ann.note != new_note
        {
            ann.note = new_note;
            ann.note_updated_at = now;
        }
        if let Some(new_color) = color {
            ann.color = new_color;
        }
        ann.updated_at = now;
        let target_spine = self.annotation_spine_index(&ann);

        let all_annotations = self.store.upsert_annotation(ann)?;
        self.snapshot.annotations = active_annotations(&all_annotations);
        let outcome = self.push_notes(&all_annotations)?;
        Ok(vec![
            ReaderEvent::AnnotationsChanged {
                spine: target_spine,
                list: self.annotations_for_spine(target_spine),
            },
            note_synced_event(outcome),
        ])
    }

    fn delete_annotation(&mut self, id: String) -> Result<Vec<ReaderEvent>> {
        let book_id = self.snapshot.book_id.clone().ok_or(ReaderError::BookNotOpen)?;
        let existing = self.store.load_annotations(&book_id)?;
        self.observe_annotations_timestamps(&existing);
        let now = self.next_now_ms();
        let deleted = self
            .store
            .soft_delete_annotation(&book_id, &id, now)?
            .ok_or(ReaderError::AnnotationNotFound(id))?;
        let target_spine = self.annotation_spine_index(&deleted);

        let all_annotations = self.store.load_annotations(&book_id)?;
        self.snapshot.annotations = active_annotations(&all_annotations);
        let outcome = self.push_notes(&all_annotations)?;
        Ok(vec![
            ReaderEvent::AnnotationsChanged {
                spine: target_spine,
                list: self.annotations_for_spine(target_spine),
            },
            note_synced_event(outcome),
        ])
    }

    fn restore_annotation(&mut self, id: String) -> Result<Vec<ReaderEvent>> {
        let book_id = self.snapshot.book_id.clone().ok_or(ReaderError::BookNotOpen)?;
        let existing = self.store.load_annotations(&book_id)?;
        self.observe_annotations_timestamps(&existing);
        let now = self.next_now_ms();
        let restored = self
            .store
            .restore_annotation(&book_id, &id, now)?
            .ok_or(ReaderError::AnnotationNotFound(id))?;
        let target_spine = self.annotation_spine_index(&restored);

        let all_annotations = self.store.load_annotations(&book_id)?;
        self.snapshot.annotations = active_annotations(&all_annotations);
        let outcome = self.push_notes(&all_annotations)?;
        Ok(vec![
            ReaderEvent::AnnotationsChanged {
                spine: target_spine,
                list: self.annotations_for_spine(target_spine),
            },
            note_synced_event(outcome),
        ])
    }

    fn sync_notes_now(&mut self) -> Result<Vec<ReaderEvent>> {
        let book_id = self.snapshot.book_id.clone().ok_or(ReaderError::BookNotOpen)?;
        let mut events = self.pull_notes_internal(false)?;
        let all_annotations = self.store.load_annotations(&book_id)?;
        self.snapshot.annotations = active_annotations(&all_annotations);
        let outcome = self.push_notes(&all_annotations)?;
        events.push(note_synced_event(outcome));
        Ok(events)
    }

    fn pull_notes_from_disk(&mut self) -> Result<Vec<ReaderEvent>> {
        if self.snapshot.book_id.is_none() {
            return Err(ReaderError::BookNotOpen);
        }
        self.pull_notes_internal(true)
    }

    fn pull_notes_internal(&mut self, push_on_conflict: bool) -> Result<Vec<ReaderEvent>> {
        let book_id = self.snapshot.book_id.clone().ok_or(ReaderError::BookNotOpen)?;
        let Some(note_rel) = self.resolve_existing_note_rel_path(&book_id)? else {
            return Ok(vec![]);
        };
        let mut all_annotations = self.store.load_annotations(&book_id)?;
        self.observe_annotations_timestamps(&all_annotations);
        let before: BTreeMap<String, Annotation> = all_annotations.iter().map(|a| (a.id.clone(), a.clone())).collect();
        let mut baseline = self.baseline.clone().unwrap_or_else(|| NoteSyncBaseline {
            book_id: book_id.clone(),
            ..Default::default()
        });
        let now = self.next_now_ms();
        let outcome = self.note_sync.pull_from_markdown(&note_rel, &mut all_annotations, &mut baseline, now)?;
        self.baseline = Some(baseline);
        if self.snapshot.note_path.is_none() && !outcome.skipped_unchanged {
            self.snapshot.note_path = Some(note_rel);
        }

        let mut events = Vec::new();
        if outcome.pulled_from_disk > 0 {
            for ann in &all_annotations {
                if before.get(&ann.id) != Some(ann) {
                    self.store.upsert_annotation(ann.clone())?;
                }
            }
            all_annotations = self.store.load_annotations(&book_id)?;
            self.snapshot.annotations = active_annotations(&all_annotations);
            events.push(ReaderEvent::AnnotationsChanged {
                spine: self.snapshot.current_spine,
                list: self.annotations_for_spine(self.snapshot.current_spine),
            });
        }
        if !outcome.conflicts.is_empty() {
            for conflict in outcome.conflicts {
                events.push(ReaderEvent::ConflictDetected { ann_id: conflict.ann_id, summary: conflict.summary });
            }
            if push_on_conflict {
                let push_outcome = self.push_notes(&all_annotations)?;
                events.push(note_synced_event(push_outcome));
            }
        }
        Ok(events)
    }

    fn push_notes(&mut self, all_annotations: &[Annotation]) -> Result<SyncOutcome> {
        let book_id = self.snapshot.book_id.clone().ok_or(ReaderError::BookNotOpen)?;
        let meta = self.snapshot.meta.clone().unwrap_or_default();
        let sidecar = self.sidecar.clone().unwrap_or_else(|| BookSidecarMeta {
            book_id: book_id.clone(),
            title: meta.title.clone(),
            authors: meta.authors.clone(),
            progress: self.snapshot.progress.clone(),
            view_mode: self.snapshot.view_mode,
            typography: self.snapshot.typography.clone(),
            updated_at: self.next_now_ms(),
            ..Default::default()
        });
        let epub_rel_path = self.epub_rel_path.clone().unwrap_or_default();
        let mut baseline = self.baseline.clone().unwrap_or_else(|| NoteSyncBaseline {
            book_id: book_id.clone(),
            ..Default::default()
        });
        let outcome = self.note_sync.push_to_markdown(&meta, &sidecar, &epub_rel_path, all_annotations, &mut baseline)?;
        self.baseline = Some(baseline);
        self.snapshot.note_path = Some(outcome.note_path.clone());
        Ok(outcome)
    }

    fn persist_progress(&mut self, progress: &BookProgress) -> Result<()> {
        if let Some(mut sidecar) = self.sidecar.clone() {
            sidecar.progress = Some(progress.clone());
            sidecar.updated_at = progress.updated_at;
            self.store.save_meta(&sidecar)?;
            self.sidecar = Some(sidecar);
        }
        Ok(())
    }

    fn resolve_existing_note_rel_path(&self, book_id: &BookId) -> Result<Option<PathBuf>> {
        if let Some(path) = &self.snapshot.note_path {
            return Ok(Some(path.clone()));
        }
        if let Some(base) = &self.baseline
            && !base.note_rel_path.is_empty()
        {
            return Ok(Some(PathBuf::from(&base.note_rel_path)));
        }
        let index = self.store.load_index()?;
        Ok(index
            .into_iter()
            .find(|entry| entry.book_id == *book_id)
            .and_then(|entry| entry.note_rel_path)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from))
    }

    fn resolve_book_paths(&self, path: &Path) -> (PathBuf, String) {
        let root = normalize_path(self.store.library_root());
        if path.is_absolute() {
            let abs = normalize_path(path);
            let rel = path_to_slash(abs.strip_prefix(&root).unwrap_or(&abs));
            (abs, rel)
        } else {
            let rel = normalize_path(path);
            let abs = normalize_path(&root.join(&rel));
            (abs, path_to_slash(&rel))
        }
    }

    fn abs_library_path(&self, rel: &Path) -> PathBuf {
        if rel.is_absolute() {
            rel.to_path_buf()
        } else {
            self.store.library_root().join(rel)
        }
    }

    fn find_spine_by_href(&self, href: &str) -> Option<usize> {
        let target = normalize_href(href);
        self.snapshot.spine.iter().find_map(|item| {
            (item.href == href || normalize_href(&item.href) == target).then_some(item.index)
        })
    }

    fn annotation_spine_index(&self, ann: &Annotation) -> usize {
        if !ann.anchor.spine_href.is_empty()
            && let Some(idx) = self.find_spine_by_href(&ann.anchor.spine_href)
        {
            return idx;
        }
        ann.spine_order
    }

    fn annotations_for_spine(&self, spine: usize) -> Vec<Annotation> {
        self.snapshot
            .annotations
            .iter()
            .filter(|ann| !ann.deleted && self.annotation_spine_index(ann) == spine)
            .cloned()
            .collect()
    }

    fn chapter_title_for_spine(&self, spine_order: usize, spine_href: &str) -> String {
        if let Some(title) = find_toc_title(&self.snapshot.toc, spine_order, true)
            .or_else(|| find_toc_title(&self.snapshot.toc, spine_order, false))
        {
            return title;
        }
        if let Some(ch) = &self.snapshot.current_chapter
            && ch.spine_index == spine_order
            && !ch.title.trim().is_empty()
        {
            return ch.title.clone();
        }
        if let Some(item) = self.snapshot.spine.get(spine_order)
            && !item.href.trim().is_empty()
        {
            return item.href.clone();
        }
        if !spine_href.trim().is_empty() {
            return spine_href.to_string();
        }
        format!("第 {} 章", spine_order + 1)
    }

    fn next_now_ms(&mut self) -> i64 {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis().min(i64::MAX as u128) as i64);
        let next = now.max(self.last_timestamp.saturating_add(1));
        self.last_timestamp = next;
        next
    }

    fn observe_timestamps(&mut self, sidecar: &BookSidecarMeta, baseline: &NoteSyncBaseline, annotations: &[Annotation]) {
        self.last_timestamp = self
            .last_timestamp
            .max(sidecar.updated_at)
            .max(sidecar.progress.as_ref().map_or(0, |p| p.updated_at))
            .max(baseline.last_sync_at);
        self.observe_annotations_timestamps(annotations);
    }

    fn observe_annotations_timestamps(&mut self, annotations: &[Annotation]) {
        for ann in annotations {
            self.last_timestamp = self
                .last_timestamp
                .max(ann.created_at)
                .max(ann.updated_at)
                .max(ann.note_updated_at);
        }
    }
}

fn active_annotations(all: &[Annotation]) -> Vec<Annotation> {
    let mut active: Vec<_> = all.iter().filter(|a| !a.deleted).cloned().collect();
    active.sort_by(Annotation::cmp_position);
    active
}

fn note_synced_event(outcome: SyncOutcome) -> ReaderEvent {
    ReaderEvent::NoteSynced {
        note_path: outcome.note_path,
        added: outcome.added,
        updated: outcome.updated,
        removed: outcome.removed,
    }
}

fn generate_unique_ann_id(existing: &[Annotation]) -> String {
    loop {
        let hex = uuid::Uuid::new_v4().simple().to_string();
        let candidate = hex[..8].to_string();
        if !existing.iter().any(|ann| ann.id == candidate) {
            return candidate;
        }
    }
}

fn find_toc_title(items: &[TocItem], spine_order: usize, exact_chapter_only: bool) -> Option<String> {
    for item in items {
        let matches_fragment = !exact_chapter_only || item.fragment.is_none();
        if item.spine_index == Some(spine_order) && matches_fragment && !item.title.trim().is_empty() {
            return Some(item.title.clone());
        }
        if let Some(title) = find_toc_title(&item.children, spine_order, exact_chapter_only) {
            return Some(title);
        }
    }
    None
}

fn normalize_href(href: &str) -> String {
    let base = href.split('#').next().unwrap_or(href).split('?').next().unwrap_or(href).trim();
    base.trim_start_matches('/').to_string()
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() { PathBuf::from(".") } else { out }
}

fn path_to_slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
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
