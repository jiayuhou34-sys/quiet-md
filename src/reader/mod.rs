mod content;
pub(crate) mod cover;
mod highlights;
mod host;
mod images;
mod layout;
mod page_anim;
mod paged;
mod paged_view;
mod popover_view;
mod progress;
mod progress_view;
mod scroll;
mod selection;
mod selection_ui;
mod toc;
mod vfs_bridge;
mod viewport;

pub(crate) use host::{import_epub, is_epub_path};
pub use layout::{CompactSlots, ReaderChromeMode, SafeAreaInsets};
#[cfg(mobile)]
pub use layout::TouchSelectionHook;
pub use paged_view::PagedViewport;
pub use popover_view::AnnotationPopoverState;
pub use scroll::ScrollViewport;
pub use selection_ui::SelectionController;
pub use vfs_bridge::VfsBookFs;

use crate::design::{Button, ButtonSize, Segment, Segmented, color};
use crate::editor_theme::Theme;
use crate::input::{TextField, TextFieldEvent};
use crate::reader::images::{ImageBox, LoadedImage};
use crate::reader::layout::{PagedLayout, ScrollLayout, scroll_layout};
use crate::reader::page_anim::{OutgoingSpread, PageTurnController, PageTurnDirection, PageTurnFrame, compute_frame};
use crate::reader::paged::PageSlice;
use crate::reader::paged_view::{MeasuredBlock, text_range_in};
use gpui::{prelude::FluentBuilder, *};
use quiet_reader::{Annotation, BlockKind, BookChapter, HighlightColor, InlineLink, NoteSyncConfig, ReaderCommand, ReaderEngine, ReaderEvent, TableBlock, TextAnchor, TocItem, TypographyConfig, ViewMode};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use web_time::Instant;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReaderHostEvent {
    OpenNote { note_path: PathBuf, ann_id: Option<String> },
    Toast(String),
    TitleChanged(String),
    Close,
}

pub struct ReaderView {
    pub(crate) engine: ReaderEngine<VfsBookFs>,
    focus: FocusHandle,
    pub(crate) scroll: ScrollViewport,
    pub(crate) paged: PagedViewport,
    pub(crate) toc: toc::TocDrawer,
    pub(crate) selection: SelectionController,
    pub(crate) popover: Option<AnnotationPopoverState>,
    pub(crate) note_input: Option<Entity<TextField>>,
    note_subscription: Option<Subscription>,
    note_focus_subscription: Option<Subscription>,
    note_dirty: bool,
    note_revision: u64,
    current_anchor: Option<TextAnchor>,
    pending_anchor: Option<TextAnchor>,
    pending_annotation: Option<String>,
    hits: viewport::HitMap,
    images: RefCell<HashMap<String, Option<LoadedImage>>>,
    compact: CompactSlots,
    body_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    page_anim: PageTurnController,
    pending_last_page: bool,
}

impl EventEmitter<ReaderHostEvent> for ReaderView {}
impl Focusable for ReaderView {
    fn focus_handle(&self, _: &App) -> FocusHandle { self.focus.clone() }
}

impl ReaderView {
    pub fn open(library_root: PathBuf, epub_path: PathBuf, device_id: impl Into<String>, cx: &mut Context<Self>) -> Self {
        let engine = ReaderEngine::new(VfsBookFs, library_root, device_id, NoteSyncConfig::default());
        let mut reader = Self {
            engine,
            focus: cx.focus_handle(),
            scroll: ScrollViewport::default(),
            paged: PagedViewport::default(),
            toc: Default::default(),
            selection: Default::default(),
            popover: None,
            note_input: None,
            note_subscription: None,
            note_focus_subscription: None,
            note_dirty: false,
            note_revision: 0,
            current_anchor: None,
            pending_anchor: None,
            pending_annotation: None,
            hits: Default::default(),
            images: Default::default(),
            compact: Default::default(),
            body_bounds: Default::default(),
            page_anim: Default::default(),
            pending_last_page: false,
        };
        reader.dispatch(ReaderCommand::SetTypography(viewport::typography_from_quiet()), cx);
        cx.spawn(async move |reader, cx| {
            let _ = reader.update(cx, |reader, cx| { reader.dispatch(ReaderCommand::OpenBook { path: epub_path }, cx); });
        }).detach();
        reader
    }

    pub fn title(&self) -> &str { self.engine.snapshot().meta.as_ref().map(|m| m.title.as_str()).unwrap_or("") }
    pub fn book_id(&self) -> Option<&quiet_reader::BookId> { self.engine.snapshot().book_id.as_ref() }
    pub fn current_note_rel_path(&self) -> Option<PathBuf> { self.engine.current_note_rel_path() }
    pub fn library_root(&self) -> &std::path::Path { self.engine.store().library_root() }
    pub fn current_note_abs_path(&self) -> Option<PathBuf> { self.current_note_rel_path().map(|rel| self.library_root().join(rel)) }

    pub fn matches_note_path(&self, path: &std::path::Path) -> bool {
        if self.current_note_abs_path().is_some_and(|abs| abs == path) { return true; }
        path.starts_with(self.library_root().join(quiet_reader::DEFAULT_NOTES_ROOT_DIR))
            && path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("md"))
    }

    pub fn open_at_annotation(&mut self, ann_id: impl Into<String>, cx: &mut Context<Self>) {
        let id = ann_id.into();
        if self.engine.book().is_none() {
            self.pending_annotation = Some(id);
            return;
        }
        self.open_annotation_now(id, cx);
    }

    fn open_annotation_now(&mut self, id: String, cx: &mut Context<Self>) {
        self.dispatch(ReaderCommand::GoToAnnotation(id.clone()), cx);
        if self.annotation(&id).is_some() { self.open_annotation_ids(vec![id], false, None, cx); }
    }

    pub fn reload_external_notes(&mut self, cx: &mut Context<Self>) {
        self.dispatch(ReaderCommand::PullNotesFromDisk, cx);
        self.refresh_note_editor(cx);
        cx.notify();
    }

    pub fn resolve_book_rel_path(roots: &[PathBuf], book_id: &quiet_reader::BookId) -> Option<(PathBuf, String)> {
        for root in roots {
            let store = quiet_reader::ReaderStore::new(VfsBookFs, root.clone(), "");
            if let Ok(entries) = store.load_index()
                && let Some(entry) = entries.into_iter().find(|e| e.book_id == *book_id)
            {
                return Some((root.clone(), entry.epub_rel_path));
            }
        }
        None
    }

    pub fn find_annotation_block(doc: &crate::model::Document, ann_id: &str) -> Option<crate::model::BlockId> {
        let mut target = None;
        doc.for_each_block(|b| {
            if target.is_none()
                && b.text.runs.iter().filter_map(|r| r.marks.link.as_deref())
                    .any(|u| quiet_reader::NoteLink::parse(u).is_ok_and(|l| l.ann_id == ann_id))
            {
                target = Some(b.id);
            }
        });
        target
    }

    #[cfg(mobile)]
    pub fn set_touch_selection_hook(&mut self, hook: Option<TouchSelectionHook>) { self.compact.touch_selection = hook; }

    pub fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        let anchor = self.reading_anchor();
        self.page_anim.cancel();
        self.scroll.cancel_glide();
        self.pending_last_page = false;
        self.selection.clear();
        self.hits.borrow_mut().clear();
        self.dispatch(ReaderCommand::SetViewMode(mode), cx);
        self.pending_anchor = Some(anchor.clone());
        self.restore_anchor(anchor);
        cx.notify();
    }

    pub fn set_typography(&mut self, typography: TypographyConfig, cx: &mut Context<Self>) {
        let anchor = self.reading_anchor();
        self.page_anim.cancel();
        self.scroll.cancel_glide();
        self.pending_last_page = false;
        self.selection.clear();
        self.dispatch(ReaderCommand::SetTypography(typography), cx);
        self.paged.invalidate();
        self.scroll.list.remeasure();
        self.pending_anchor = Some(anchor.clone());
        self.restore_anchor(anchor);
        cx.notify();
    }

    fn dispatch(&mut self, command: ReaderCommand, cx: &mut Context<Self>) -> bool {
        match self.engine.dispatch(command) {
            Ok(events) => {
                for event in events { self.reduce(event, cx); }
                true
            }
            Err(error) => {
                cx.emit(ReaderHostEvent::Toast(error.to_string()));
                false
            }
        }
    }

    fn reduce(&mut self, event: ReaderEvent, cx: &mut Context<Self>) {
        match event {
            ReaderEvent::BookOpened { meta, progress, .. } => {
                cx.emit(ReaderHostEvent::TitleChanged(meta.title));
                if let Some(progress) = progress { self.current_anchor = Some(progress.anchor); }
            }
            ReaderEvent::ChapterLoaded { chapter, .. } => {
                self.hits.borrow_mut().clear();
                self.images.borrow_mut().clear();
                self.scroll.sync_chapter(&chapter);
                self.selection.clear();
                if let Some(anchor) = self.pending_anchor.take().or_else(|| self.current_anchor.clone()) {
                    self.pending_anchor = Some(anchor.clone());
                    self.restore_anchor(anchor);
                }
                if let Some(id) = self.pending_annotation.take() { self.open_annotation_now(id, cx); }
            }
            ReaderEvent::PositionChanged { progress } => {
                self.pending_anchor = Some(progress.anchor.clone());
                self.restore_anchor(progress.anchor);
            }
            ReaderEvent::AnnotationsChanged { .. } => self.refresh_note_editor(cx),
            ReaderEvent::NoteSynced { .. } => {}
            ReaderEvent::OpenNoteAt { note_path, ann_id } => cx.emit(ReaderHostEvent::OpenNote { note_path, ann_id: Some(ann_id) }),
            ReaderEvent::ConflictDetected { summary, .. } => cx.emit(ReaderHostEvent::Toast(summary)),
            ReaderEvent::Toast(text) => cx.emit(ReaderHostEvent::Toast(text)),
        }
        cx.notify();
    }

    fn current_chapter(&self) -> Option<Arc<BookChapter>> { self.engine.snapshot().current_chapter.clone() }

    fn reading_anchor(&self) -> TextAnchor {
        let Some(chapter) = self.current_chapter() else { return self.current_anchor.clone().unwrap_or_default() };
        match self.engine.snapshot().view_mode {
            ViewMode::Scroll => self.scroll.top_anchor(&chapter),
            ViewMode::Paged => self.paged.top_anchor(&chapter),
        }
    }

    fn restore_anchor(&mut self, anchor: TextAnchor) {
        self.current_anchor = Some(anchor.clone());
        match self.engine.snapshot().view_mode {
            ViewMode::Scroll => self.scroll.go_to(&anchor),
            ViewMode::Paged => self.paged.go_to(&anchor),
        }
    }

    fn toc_title_for_spine(items: &[TocItem], spine: usize) -> Option<String> {
        for item in items {
            if item.spine_index == Some(spine) && !item.title.is_empty() { return Some(item.title.clone()); }
            if let Some(found) = Self::toc_title_for_spine(&item.children, spine) { return Some(found); }
        }
        None
    }

    fn has_next_chapter(&self) -> bool {
        let s = self.engine.snapshot();
        s.current_spine + 1 < s.spine.len()
    }

    fn next_chapter_label(&self) -> Option<String> {
        let s = self.engine.snapshot();
        let next = s.current_spine + 1;
        if next >= s.spine.len() { return None }
        Some(Self::toc_title_for_spine(&s.toc, next).unwrap_or_default())
    }

    fn capture_outgoing_spread(&self) -> Option<OutgoingSpread> {
        let chapter = self.current_chapter()?;
        if self.paged.pages.is_empty() { return None }
        Some(OutgoingSpread {
            chapter,
            pages: self.paged.pages.clone(),
            measured: self.paged.measured.clone(),
            spread: self.paged.group(),
            layout: self.paged.layout,
            next_chapter_title: self.next_chapter_label(),
        })
    }

    fn body_size(&self, window: &Window, mode: ReaderChromeMode, safe: SafeAreaInsets) -> (f32, f32) {
        if let Some(bounds) = self.body_bounds.get() {
            return (f32::from(bounds.size.width), f32::from(bounds.size.height));
        }
        let fallback_w: f32 = (window.viewport_size().width - px(safe.horizontal()) - px(if self.toc.open && mode == ReaderChromeMode::Desktop { 280. } else { 0. })).into();
        let fallback_h: f32 = (window.viewport_size().height - px(88.)).into();
        (fallback_w, fallback_h)
    }

    /// The scroll column, and the height of the area it scrolls in.
    fn current_scroll_layout(&self, window: &Window) -> (ScrollLayout, f32) {
        let mode = layout::chrome_mode(window);
        let (w, h) = self.body_size(window, mode, self.compact.safe_area);
        (scroll_layout(w, h), h)
    }

    pub(crate) fn go_to_spine(&mut self, spine: usize, cx: &mut Context<Self>) {
        self.page_anim.cancel();
        self.pending_last_page = false;
        self.go_to_spine_inner(spine, cx);
    }

    fn go_to_spine_turn(&mut self, spine: usize, direction: PageTurnDirection, land_on_last: bool, cx: &mut Context<Self>) {
        if self.engine.snapshot().view_mode == ViewMode::Paged
            && let Some(outgoing) = self.capture_outgoing_spread()
        {
            self.page_anim.start(direction, outgoing, Instant::now());
        } else {
            self.page_anim.cancel();
        }
        self.pending_last_page = land_on_last;
        self.go_to_spine_inner(spine, cx);
    }

    fn go_to_spine_inner(&mut self, spine: usize, cx: &mut Context<Self>) {
        self.close_popover(cx);
        self.selection.clear();
        self.current_anchor = None;
        self.pending_anchor = None;
        self.scroll.cancel_glide();
        self.paged.invalidate();
        self.paged.page = 0;
        self.dispatch(ReaderCommand::GoToSpine(spine), cx);
    }

    fn next_chapter(&mut self, cx: &mut Context<Self>) {
        let next = self.engine.snapshot().current_spine + 1;
        if next < self.engine.snapshot().spine.len() {
            self.go_to_spine_turn(next, PageTurnDirection::Forward, false, cx);
        }
    }

    fn previous_chapter(&mut self, cx: &mut Context<Self>) {
        if let Some(previous) = self.engine.snapshot().current_spine.checked_sub(1) {
            let paged = self.engine.snapshot().view_mode == ViewMode::Paged;
            self.go_to_spine_turn(previous, PageTurnDirection::Backward, paged, cx);
        }
    }

    fn next_page(&mut self, cx: &mut Context<Self>) {
        let paged = self.engine.snapshot().view_mode == ViewMode::Paged;
        self.close_popover(cx);
        self.selection.clear();
        match self.engine.snapshot().view_mode {
            ViewMode::Paged => {
                let outgoing = self.capture_outgoing_spread();
                if self.paged.next() {
                    if let Some(out) = outgoing { self.page_anim.start(PageTurnDirection::Forward, out, Instant::now()); }
                } else {
                    self.next_chapter(cx);
                    return;
                }
            }
            ViewMode::Scroll => {
                if self.scroll.at_end() { self.next_chapter(cx); return; } else { self.scroll.glide_pages(1., Instant::now(), crate::phone::system().reduce_motion); }
            }
        }
        if paged { self.hits.borrow_mut().clear(); }
        self.current_anchor = Some(self.reading_anchor());
        cx.notify();
    }

    fn previous_page(&mut self, cx: &mut Context<Self>) {
        let paged = self.engine.snapshot().view_mode == ViewMode::Paged;
        self.close_popover(cx);
        self.selection.clear();
        match self.engine.snapshot().view_mode {
            ViewMode::Paged => {
                let outgoing = self.capture_outgoing_spread();
                if self.paged.previous() {
                    if let Some(out) = outgoing { self.page_anim.start(PageTurnDirection::Backward, out, Instant::now()); }
                } else {
                    self.previous_chapter(cx);
                    return;
                }
            }
            ViewMode::Scroll => {
                if self.scroll.at_start() { self.previous_chapter(cx); return; } else { self.scroll.glide_pages(-1., Instant::now(), crate::phone::system().reduce_motion); }
            }
        }
        if paged { self.hits.borrow_mut().clear(); }
        self.current_anchor = Some(self.reading_anchor());
        cx.notify();
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let modifiers = &ev.keystroke.modifiers;
        if key == "escape" {
            if self.popover.is_some() { self.close_popover(cx); }
            else if self.selection.anchor.is_some() { self.selection.clear(); cx.notify(); }
            else if self.toc.open { self.toc.open = false; cx.notify(); }
            else { cx.emit(ReaderHostEvent::Close); }
            cx.stop_propagation();
            return;
        }
        if self.note_input.as_ref().is_some_and(|f| f.read(cx).is_focused(window)) { return }
        if modifiers.platform || modifiers.control || modifiers.alt { return }
        match key {
            "right" | "space" if !modifiers.shift => self.next_page(cx),
            "left" | "space" => self.previous_page(cx),
            "pagedown" => self.next_page(cx),
            "pageup" => self.previous_page(cx),
            "down" if self.engine.snapshot().view_mode == ViewMode::Scroll => { self.scroll.glide_lines(2., Instant::now(), crate::phone::system().reduce_motion); cx.notify(); }
            "up" if self.engine.snapshot().view_mode == ViewMode::Scroll => { self.scroll.glide_lines(-2., Instant::now(), crate::phone::system().reduce_motion); cx.notify(); }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn prune_scroll_hits(&self) {
        let top = self.scroll.list.logical_scroll_top().item_ix;
        let first = top.saturating_sub(100);
        let last = top + 100;
        self.hits.borrow_mut().retain(|ix, _| {
            if (*ix >= first && *ix <= last) || self.scroll.list.item_is_above_viewport(*ix).is_none() && self.scroll.list.item_is_below_viewport(*ix).is_none() { return true }
            !(self.scroll.list.item_is_above_viewport(*ix) == Some(true) && *ix < first
                || self.scroll.list.item_is_below_viewport(*ix) == Some(true) && *ix > last)
        });
    }

    fn scroll_item(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(chapter) = self.current_chapter() else { return div().into_any_element() };
        let (layout, body_h) = self.current_scroll_layout(window);
        let area = images::scroll_box(&layout, body_h, images::is_image_only_chapter(&chapter));
        let row = |child: Div| {
            div().w_full().flex().justify_center().px(px(layout.pad_x))
                .when(ix == 0, |d| d.pt(px(16.)))
                .child(div().w_full().max_w(px(layout.content_width)).child(child))
                .into_any_element()
        };
        if ix == chapter.blocks.len() {
            let end = if self.has_next_chapter() {
                div().w_full().py(px(36.)).flex().justify_center()
                    .child(Button::outline("reader-next-chapter").label(crate::settings::tr("下一章", "Next Chapter")).icon_end("arrow-right")
                        .on_click(cx.listener(|reader, _, _, cx| reader.next_chapter(cx))))
            } else {
                div().w_full().py(px(36.)).flex().justify_center()
                    .text_size(px(crate::design::G.text)).text_color(color::muted_foreground())
                    .child(crate::settings::tr("已读完全书", "Finished reading"))
            };
            return row(end);
        }
        row(self.block_element(&chapter, ix, None, area, None, Some(&self.hits), window, cx))
    }

    fn page_element(
        &self,
        chapter: &BookChapter,
        pages: &[PageSlice],
        measured: &[MeasuredBlock],
        page: usize,
        layout: PagedLayout,
        hits: Option<&viewport::HitMap>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(slice) = pages.get(page) else { return div().size_full().into_any_element() };
        let typography = &self.engine.snapshot().typography;
        let area = images::paged_box(&layout, images::is_image_only_chapter(chapter));
        let mut column = div().size_full().px(px(layout.pad_x)).py(px(layout.pad_y)).flex().flex_col();
        let mut trailing: Option<f32> = None;
        let end_block = slice.end_block.min(chapter.blocks.len().saturating_sub(1));
        for ix in slice.start_block..=end_block {
            if let Some(range) = text_range_in(pages, measured, page, ix) {
                let (gap_before, gap_after) = chapter.blocks.get(ix).map_or((0., 0.), |b| viewport::gap_for(b, typography));
                let top_gap = trailing.map_or(0., |prev| prev.max(gap_before));
                trailing = Some(gap_after);
                column = column.child(self.block_element(chapter, ix, Some(range), area, Some(top_gap), hits, window, cx));
            }
        }
        column.into_any_element()
    }

    fn chapter_end_card(&self, next_chapter_title: Option<&str>, layout: PagedLayout, interactive: bool, cx: &mut Context<Self>) -> AnyElement {
        let has_next = next_chapter_title.is_some();
        let next_title = next_chapter_title.unwrap_or("").trim().to_string();
        let heading = if has_next {
            crate::settings::tr("本章已读完", "End of chapter")
        } else {
            crate::settings::tr("已读完全书", "Finished reading")
        };
        let mut card = div().max_w(px(320.)).px(px(28.)).py(px(24.)).rounded(px(crate::design::R + 2.))
            .bg(color::muted()).flex().flex_col().items_center().gap(px(12.)).font_family(crate::theme::ui_family())
            .child(div().w(px(32.)).h(px(2.)).rounded_full().bg(color::border()))
            .child(div().text_size(px(crate::design::G.text)).font_weight(FontWeight::MEDIUM).text_color(color::foreground()).child(heading));
        if has_next {
            if !next_title.is_empty() {
                card = card.child(div().text_size(px(crate::design::G.text_xs)).text_color(color::muted_foreground()).text_align(gpui::TextAlign::Center).child(next_title));
            }
            let btn_id = if interactive { "reader-paged-next-chapter" } else { "reader-paged-next-chapter-outgoing" };
            let mut btn = Button::outline(btn_id).label(crate::settings::tr("下一章", "Next Chapter")).icon_end("arrow-right");
            if interactive { btn = btn.on_click(cx.listener(|reader, _, _, cx| reader.next_chapter(cx))); }
            card = card.child(div().pt(px(4.)).child(btn));
        } else {
            let book_title = self.title().to_string();
            if !book_title.is_empty() {
                card = card.child(div().text_size(px(crate::design::G.text_xs)).text_color(color::muted_foreground()).text_align(gpui::TextAlign::Center).child(format!("《{book_title}》")));
            }
        }
        div().size_full().px(px(layout.pad_x)).py(px(layout.pad_y)).flex().items_center().justify_center().child(card).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_spread(
        &self,
        chapter: &BookChapter,
        pages: &[PageSlice],
        measured: &[MeasuredBlock],
        spread: Range<usize>,
        layout: PagedLayout,
        next_chapter_title: Option<&str>,
        hits: Option<&viewport::HitMap>,
        interactive: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if layout.columns <= 1 {
            let page = spread.start;
            return div().size_full().overflow_hidden()
                .child(self.page_element(chapter, pages, measured, page, layout, hits, window, cx))
                .into_any_element();
        }
        let left_page = spread.start;
        let right_page = spread.start + 1;
        let left = self.page_element(chapter, pages, measured, left_page, layout, hits, window, cx);
        let right = if right_page < spread.end {
            self.page_element(chapter, pages, measured, right_page, layout, hits, window, cx)
        } else {
            self.chapter_end_card(next_chapter_title, layout, interactive, cx)
        };
        div().size_full().flex().items_stretch()
            .child(div().flex_1().min_w_0().h_full().overflow_hidden().child(left))
            .child(div().w(px(layout.divider_width)).h_full().flex_none().py(px(layout.pad_y)).child(div().size_full().bg(color::border())))
            .child(div().flex_1().min_w_0().h_full().overflow_hidden().child(right))
            .into_any_element()
    }

    /// A page of the spread the turn is leaving, drawn without hit targets: it is on its way out.
    fn outgoing_page(&self, outgoing: &OutgoingSpread, offset: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let ix = outgoing.spread.start + offset;
        if offset > 0 && ix >= outgoing.pages.len() { return self.chapter_end_card(outgoing.next_chapter_title.as_deref(), outgoing.layout, false, cx) }
        self.page_element(&outgoing.chapter, &outgoing.pages, &outgoing.measured, ix, outgoing.layout, None, window, cx)
    }

    /// The sheet in mid-turn. A page that turns is a sheet of paper: what is still on the page
    /// stays flat, what has been lifted wraps a cylinder (the frame's `band`), and what has come
    /// over lies flat on the other side (its `flap`), showing the back of the sheet — the page
    /// the turn is heading for.
    fn render_turn(&self, outgoing: &OutgoingSpread, frame: &PageTurnFrame, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let layout = outgoing.layout;
        let two = layout.columns > 1;
        let forward = frame.direction == PageTurnDirection::Forward;
        let column = layout.column_width;
        let gutter = layout.divider_width;
        let body_w = if two { column * 2. + gutter } else { column };
        // The sheet that turns is the right-hand page going forward, the left-hand one going back.
        let sheet_x = if two && forward { column + gutter } else { 0. };
        let (flat_x, flat_w) = if forward { (sheet_x, frame.fold) } else { (sheet_x + frame.fold, column - frame.fold) };
        let band_x = sheet_x + frame.band.start;
        let band_w = frame.band.end - frame.band.start;
        let flap_x = sheet_x + frame.flap.start;
        let flap_w = frame.flap.end - frame.flap.start;
        let free_x = if forward { flap_x } else { flap_x + flap_w };
        let flap_visible = flap_w > 0.5 && flap_x + flap_w > 0. && flap_x < body_w;

        let lift = frame.lift;
        let shade = |x: f32, w: f32, from: Hsla, to: Hsla| {
            div().absolute().top_0().left(px(x)).w(px(w)).h_full()
                .bg(linear_gradient(90., linear_color_stop(from, 0.), linear_color_stop(to, 1.)))
        };
        let dark = |a: f32| gpui::black().opacity(a * lift);
        let lit = |a: f32| gpui::white().opacity(a * lift);

        // The back of the sheet is the page the turn heads for. In a spread that is the incoming
        // spread's facing page: it travels with the flap and lands exactly where that page will
        // stand. Where the incoming spread is one wide page it stands in place and the flap
        // uncovers it. A single page has no facing page to show, so its back is blank paper.
        let incoming = self.paged.layout;
        let spread_back = two && incoming.columns > 1;
        let back = match self.current_chapter() {
            Some(chapter) if flap_visible && two => {
                let offset = if forward { 0 } else { 1 };
                if spread_back && (offset == 0 || self.paged.page + 1 < self.paged.pages.len()) {
                    let page = self.page_element(&chapter, &self.paged.pages, &self.paged.measured, self.paged.page + offset, incoming, None, window, cx);
                    // The sheet's free edge is the flap's far end, and the sheet is read from that
                    // edge: the page's left edge going forward, its right edge going back. Neither
                    // may travel past where the page will stand once the turn is over.
                    let x = if forward {
                        flap_x.max(0.)
                    } else {
                        (flap_x + flap_w).min(incoming.column_width * 2. + incoming.divider_width) - incoming.column_width
                    };
                    Some((page, x))
                } else if !spread_back {
                    let page = self.page_element(&chapter, &self.paged.pages, &self.paged.measured, self.paged.page, incoming, None, window, cx);
                    Some((page, 0.))
                } else {
                    None
                }
            }
            _ => None,
        };
        let paper = if back.is_some() { Theme::bg_body() } else { crate::theme::raised(Theme::bg_body()) };

        // Under the sheet: the spread the turn is heading for.
        let mut turn = div().relative().size_full().overflow_hidden().child(match self.current_chapter() {
            Some(chapter) => self.render_spread(&chapter, &self.paged.pages, &self.paged.measured, self.paged.group(), incoming, self.next_chapter_label().as_deref(), Some(&self.hits), true, window, cx),
            None => div().size_full().into_any_element(),
        });
        // The page of the old spread that stays where it is, beside the sheet.
        if two {
            let staying = self.outgoing_page(outgoing, if forward { 0 } else { 1 }, window, cx);
            turn = turn.child(div().absolute().top_0().left(px(if forward { 0. } else { column + gutter })).w(px(column)).h_full().overflow_hidden()
                .bg(Theme::bg_body()).child(staying));
        }
        // The lifted sheet shades the page it is uncovering.
        let crest = 14. + 1.4 * frame.radius;
        turn = turn.child(if forward { shade(sheet_x + frame.fold, crest, dark(0.34), dark(0.)) } else { shade(sheet_x + frame.fold - crest, crest, dark(0.), dark(0.34)) });
        // What is still flat on the page, cut at the fold.
        if flat_w > 0.5 {
            let sheet = self.outgoing_page(outgoing, if two && forward { 1 } else { 0 }, window, cx);
            turn = turn.child(div().absolute().top_0().left(px(flat_x)).w(px(flat_w)).h_full().overflow_hidden().bg(Theme::bg_body())
                .child(div().absolute().top_0().left(px(sheet_x - flat_x)).w(px(column)).h_full().child(sheet)));
        }
        // The sheet's free edge shades the page it has come down on.
        let edge = 8. + 0.5 * frame.radius;
        turn = turn.child(if forward { shade(free_x - edge, edge, dark(0.), dark(0.24)) } else { shade(free_x, edge, dark(0.24), dark(0.)) });
        // The flap: the back of the sheet, lying flat on the other side of the curl.
        if flap_visible {
            let mut flap = div().absolute().top_0().left(px(flap_x)).w(px(flap_w)).h_full().overflow_hidden().bg(paper);
            if let Some((page, x)) = back {
                flap = flap.child(div().absolute().top_0().left(px(x - flap_x)).w(px(incoming.column_width)).h_full().child(page));
            }
            let (near, far) = if forward { (dark(0.03), dark(0.14)) } else { (dark(0.14), dark(0.03)) };
            turn = turn.child(flap
                .child(shade(0., flap_w, near, far))
                // The paper's own edge: a shade in the light look, a rim of light in the dark one, where a shadow would not show.
                .child(div().absolute().top_0().left(px(if forward { 0. } else { flap_w - 1. })).w(px(1.)).h_full()
                    .bg(if crate::theme::dark() { lit(0.16) } else { dark(0.28) })));
        }
        // The curl: the paper wrapped over the cylinder, lit on top and dark in the crease at the fold.
        if band_w > 0.5 && band_x + band_w > 0. && band_x < body_w {
            let half = band_w / 2.;
            turn = turn.child(div().absolute().top_0().left(px(band_x)).w(px(band_w)).h_full().bg(paper))
                .child(if forward { shade(band_x, half, dark(0.14), lit(0.18)) } else { shade(band_x, half, dark(0.38), lit(0.18)) })
                .child(if forward { shade(band_x + half, half, lit(0.18), dark(0.38)) } else { shade(band_x + half, half, lit(0.18), dark(0.14)) });
        }
        turn.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn block_element(
        &self,
        chapter: &BookChapter,
        ix: usize,
        range: Option<Range<usize>>,
        area: ImageBox,
        top_gap: Option<f32>,
        hits: Option<&viewport::HitMap>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(block) = chapter.blocks.get(ix) else { return div() };
        let snapshot = self.engine.snapshot();
        let annotations: Vec<Annotation> = snapshot.annotations.iter().filter(|a| a.anchor.spine_href == chapter.href).cloned().collect();
        let typography = snapshot.typography.clone();
        let selection = if hits.is_some() { self.selection.anchor.clone() } else { None };
        let mut out = div().relative().w_full().flex_none();
        out = match top_gap {
            Some(gap) => out.mt(px(gap)),
            None => out.py(px(typography.paragraph_spacing / 2.)),
        };
        let badge_top = top_gap.map_or(typography.paragraph_spacing / 2. + 2., |_| 2.);
        match &block.kind {
            BlockKind::Heading(_) | BlockKind::Paragraph | BlockKind::Blockquote | BlockKind::ListItem { .. } | BlockKind::CodeBlock { .. } => {
                let display_start = range.as_ref().map_or(0, |r| r.start);
                let display = viewport::display_block(block, ix, &typography, &annotations, selection.as_ref(), range);
                let mut text = viewport::text_container(&display, ix, display_start, block.plain_text().len(), hits);
                if matches!(block.kind, BlockKind::Heading(_)) { text = text.font_weight(FontWeight::SEMIBOLD); }
                if matches!(block.kind, BlockKind::Blockquote) {
                    out = out.pl(px(16.)).border_l_1().border_color(Theme::quote_bar()).text_color(Theme::text_caption());
                }
                if matches!(block.kind, BlockKind::CodeBlock { .. }) {
                    out = out.px(px(14.)).py(px(12.)).rounded(px(crate::design::R - 4.)).bg(Theme::code_bg());
                }
                out = out.child(text);
                if hits.is_some() {
                    let ids: Vec<String> = annotations.iter().filter(|a| !a.deleted && a.has_note() && a.anchor.end_block == ix).map(|a| a.id.clone()).collect();
                    if !ids.is_empty() {
                        let color = annotations.iter().find(|a| ids.first() == Some(&a.id)).map_or(HighlightColor::Yellow, |a| a.color);
                        let weak = cx.weak_entity();
                        out = out.child(div().absolute().right(px(-24.)).top(px(badge_top)).child(highlights::note_badge(ids.clone(), color, move |window, cx| {
                            let ids = ids.clone();
                            let _ = weak.update(cx, |reader, cx| reader.open_annotation_ids(ids, false, Some(window), cx));
                        })));
                    }
                }
            }
            BlockKind::Image { href, alt, caption } => {
                let area = area.with_caption(caption.is_some());
                let picture = match self.image(href) {
                    Some(loaded) => {
                        let alt = alt.clone();
                        let element = match loaded.natural.and_then(|natural| images::display_size(natural, area)) {
                            Some((width, height)) => img(loaded.image).w(px(width)).h(px(height)),
                            None => img(loaded.image).w_full().max_h(px(area.max_height)).object_fit(ObjectFit::Contain),
                        };
                        // bytes that decode to nothing show what a missing image shows
                        element.with_fallback(move || image_placeholder(&alt, area).into_any_element()).into_any_element()
                    }
                    None => image_placeholder(alt, area).into_any_element(),
                };
                out = out.child(div().w_full().flex().flex_col().items_center().gap(px(8.))
                    .child(picture)
                    .children(caption.as_ref().map(|c| div().text_size(px(13.)).text_color(Theme::text_caption()).child(c.clone()))));
            }
            BlockKind::Table(table) => out = out.child(self.table(table)),
            BlockKind::Divider => out = out.child(div().h(px(1.)).w_full().my(px(12.)).bg(Theme::line_divider())),
        }
        let _ = window;
        out
    }

    fn table(&self, table: &TableBlock) -> Div {
        let mut root = div().w_full().flex().flex_col().rounded(px(crate::design::R - 4.)).overflow_hidden().border_1().border_color(Theme::table_line());
        for (row_ix, row) in table.headers.iter().chain(&table.rows).enumerate() {
            let mut line = div().w_full().flex().border_b_1().border_color(Theme::table_line());
            for cell in &row.cells {
                let text = viewport::inline_text(&cell.spans, &self.engine.snapshot().typography);
                line = line.child(div().flex_1().min_w_0().px(px(8.)).py(px(8.)).border_r_1().border_color(Theme::table_line())
                    .when(row_ix < table.headers.len() || cell.header, |d| d.bg(Theme::table_header()).font_weight(FontWeight::SEMIBOLD))
                    .child(text));
            }
            root = root.child(line);
        }
        root
    }

    /// The pixel size of every image in `chapter`, read once so that the page break is
    /// measured against the same box the page draws.
    fn image_sizes(&self, chapter: &BookChapter) -> HashMap<String, Option<(f32, f32)>> {
        chapter.blocks.iter().filter_map(|block| match &block.kind {
            BlockKind::Image { href, .. } => Some((href.clone(), self.image(href).and_then(|loaded| loaded.natural))),
            _ => None,
        }).collect()
    }

    /// The image `href` points at, read once per chapter. A miss is remembered too, so that a
    /// broken image is not looked up (and logged) again on every frame.
    fn image(&self, href: &str) -> Option<LoadedImage> {
        if let Some(cached) = self.images.borrow().get(href) { return cached.clone(); }
        self.engine.book()?; // no book open yet: nothing to read, and nothing to remember
        let loaded = self.load_image(href);
        self.images.borrow_mut().insert(href.to_string(), loaded.clone());
        loaded
    }

    fn load_image(&self, href: &str) -> Option<LoadedImage> {
        let bytes = match self.engine.book()?.read_resource(href) {
            Ok(bytes) => bytes,
            Err(error) => { log::warn!("reader: image {href} is not in the book: {error}"); return None; }
        };
        let Some((format, sized)) = images::resolve_format(&bytes, href) else {
            log::warn!("reader: image {href} is in a format that cannot be drawn ({} bytes)", bytes.len());
            return None;
        };
        let natural = sized.and_then(|format| images::probe_dimensions(&bytes, format));
        Some(LoadedImage { image: Arc::new(Image::from_bytes(format, bytes)), natural })
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.popover.is_some() { self.close_popover(cx); }
        let Some(position) = viewport::hit_at(&self.hits, ev.position) else {
            self.selection.clear();
            cx.notify();
            return;
        };
        self.selection.begin(position);
        cx.notify();
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selection.dragging { return }
        if let (Some(position), Some(chapter)) = (viewport::nearest_hit_at(&self.hits, ev.position), self.current_chapter()) {
            self.selection.extend(position, &chapter);
            self.selection.bar_bounds = None;
            cx.notify();
        }
    }

    fn try_edge_page_turn(&mut self, at: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        if self.engine.snapshot().view_mode != ViewMode::Paged { return }
        if let Some(b) = self.body_bounds.get() {
            if !b.contains(&at) || f32::from(b.size.width) <= 1. { return }
            let x = f32::from(at.x - b.origin.x) / f32::from(b.size.width);
            if x < 0.15 { self.previous_page(cx); } else if x > 0.85 { self.next_page(cx); }
        } else {
            let x = f32::from(at.x) / f32::from(window.viewport_size().width).max(1.);
            if x < 0.15 { self.previous_page(cx); } else if x > 0.85 { self.next_page(cx); }
        }
    }

    fn on_mouse_up(&mut self, ev: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selection.dragging {
            if self.engine.snapshot().view_mode == ViewMode::Paged && viewport::hit_at(&self.hits, ev.position).is_none() {
                self.try_edge_page_turn(ev.position, window, cx);
            }
            return;
        }
        let Some(chapter) = self.current_chapter() else { return };
        if let Some(position) = viewport::nearest_hit_at(&self.hits, ev.position) { self.selection.finish(position, &chapter); }
        self.selection.dragging = false;
        if let Some(anchor) = self.selection.anchor.clone() {
            self.selection.bar_bounds = viewport::anchor_bounds(&self.hits, &anchor);
            if cfg!(mobile) { self.compact.select_from_touch(anchor, window, cx); }
        } else if let Some(position) = self.selection.start {
            let ids = highlights::at_position(&self.engine.snapshot().annotations, &chapter.href, position);
            if !ids.is_empty() {
                self.open_annotation_ids(ids, false, Some(window), cx);
            } else if let Some(link) = chapter.blocks.get(position.block).and_then(|b| viewport::inline_link_at(b, position.utf8)) {
                self.follow_link(link, cx);
            }
            self.selection.clear();
        } else {
            self.try_edge_page_turn(ev.position, window, cx);
        }
        cx.notify();
    }

    fn follow_link(&mut self, link: InlineLink, cx: &mut Context<Self>) {
        match link {
            InlineLink::Internal { href, .. } => {
                let target = self.engine.snapshot().spine.iter().find(|s| s.href == href || s.href.ends_with(&href)).map(|s| s.index);
                if let Some(spine) = target { self.go_to_spine(spine, cx); }
            }
            InlineLink::Footnote(id) => {
                let text = self.current_chapter().and_then(|chapter| content::footnote_text(&chapter, &id));
                let message = text.unwrap_or_else(|| format!("{}: {id}", crate::settings::tr("脚注", "Footnote")));
                cx.emit(ReaderHostEvent::Toast(message));
            }
            InlineLink::External(url) => cx.open_url(&url),
        }
    }

    pub(crate) fn annotation(&self, id: &str) -> Option<Annotation> {
        self.engine.snapshot().annotations.iter().find(|a| a.id == id && !a.deleted).cloned()
    }

    pub(crate) fn open_annotation_ids(&mut self, ids: Vec<String>, focus: bool, mut window: Option<&mut Window>, cx: &mut Context<Self>) {
        if ids.is_empty() { return }
        self.flush_note(cx);
        let bounds = highlights::bounds_for_annotations(&self.engine.snapshot().annotations, &ids, ids.first().map(String::as_str), &self.hits);
        self.popover = Some(AnnotationPopoverState { ids, selected: 0, resolved: bounds.is_some(), anchor: bounds.unwrap_or_default(), opened_at: Instant::now(), expanded_quote: false, confirm_delete: false });
        // the text may be laid out only after this frame: look again once it has had the time, and
        // failing that show the popover at the top of the page
        cx.spawn(async move |reader, cx| {
            cx.background_executor().timer(popover_view::POPOVER_SETTLE + Duration::from_millis(20)).await;
            let _ = reader.update(cx, |reader, cx| if reader.popover.as_ref().is_some_and(|p| !p.resolved) { cx.notify() });
        }).detach();
        self.load_popover_editor(cx);
        self.note_focus_subscription = window.as_deref_mut().zip(self.note_input.clone()).map(|(window, field)| {
            let handle = field.focus_handle(cx);
            cx.on_focus_out(&handle, window, |reader, _, _, cx| reader.flush_note(cx))
        });
        if focus && let (Some(field), Some(window)) = (&self.note_input, window) {
            let handle = field.focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn load_popover_editor(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.popover.as_ref().and_then(|p| p.current_id()).map(str::to_string) else { return };
        let note = self.annotation(&id).map_or_else(String::new, |a| a.note);
        let field = cx.new(|cx| {
            let mut field = TextField::new(crate::settings::tr("写下这条摘录的批注…", "Write an annotation…"), cx);
            field.multiline = true;
            field.wrap = true;
            field.size = crate::design::G.text;
            field.line_height = crate::design::text::SM_LINE;
            field.set_text(&note, cx);
            field
        });
        self.note_dirty = false;
        self.note_subscription = Some(cx.subscribe(&field, |reader, field, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Changed => reader.note_changed(field, cx),
            TextFieldEvent::Cancel => reader.close_popover(cx),
            _ => {}
        }));
        self.note_input = Some(field);
    }

    fn note_changed(&mut self, _field: Entity<TextField>, cx: &mut Context<Self>) {
        self.note_dirty = true;
        self.note_revision = self.note_revision.wrapping_add(1);
        let revision = self.note_revision;
        cx.spawn(async move |reader, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let _ = reader.update(cx, |reader, cx| {
                if reader.note_revision == revision { reader.flush_note(cx); }
            });
        }).detach();
    }

    fn flush_note(&mut self, cx: &mut Context<Self>) {
        if !self.note_dirty { return }
        let (Some(id), Some(field)) = (self.popover.as_ref().and_then(|p| p.current_id()).map(str::to_string), self.note_input.clone()) else { return };
        let note = field.read(cx).text.clone();
        if self.dispatch(ReaderCommand::UpdateAnnotation { id, note: Some(note), color: None }, cx) {
            self.note_dirty = false;
        }
    }

    fn refresh_note_editor(&mut self, cx: &mut Context<Self>) {
        if self.note_dirty { return }
        let (Some(id), Some(field)) = (self.popover.as_ref().and_then(|p| p.current_id()).map(str::to_string), self.note_input.clone()) else { return };
        if let Some(annotation) = self.annotation(&id) {
            field.update(cx, |field, cx| if field.text != annotation.note { field.set_text(&annotation.note, cx); });
        }
    }

    /// Where the popover hangs when the text it annotates is not laid out: the top of the reading area.
    fn popover_fallback_anchor(&self, window: &Window) -> Bounds<Pixels> {
        match self.body_bounds.get() {
            Some(b) => Bounds::new(point(b.origin.x, b.top()), size(b.size.width, px(0.))),
            None => Bounds::new(point(px(0.), px(0.)), size(window.viewport_size().width, px(0.))),
        }
    }

    pub(crate) fn close_popover(&mut self, cx: &mut Context<Self>) {
        if self.popover.is_none() { return }
        self.flush_note(cx);
        self.popover = None;
        self.note_input = None;
        self.note_subscription = None;
        self.note_focus_subscription = None;
        self.note_dirty = false;
        cx.notify();
    }

    pub(crate) fn cycle_annotation(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.flush_note(cx);
        if let Some(popover) = &mut self.popover { popover.cycle(delta); }
        self.load_popover_editor(cx);
        cx.notify();
    }

    pub(crate) fn set_annotation_color(&mut self, id: &str, color: HighlightColor, cx: &mut Context<Self>) {
        self.flush_note(cx);
        self.dispatch(ReaderCommand::UpdateAnnotation { id: id.to_string(), note: None, color: Some(color) }, cx);
    }

    pub(crate) fn request_delete_annotation(&mut self, id: &str, cx: &mut Context<Self>) {
        self.flush_note(cx);
        let confirmed = self.popover.as_ref().is_some_and(|p| p.confirm_delete);
        if !confirmed {
            if let Some(popover) = &mut self.popover { popover.confirm_delete = true; }
            cx.notify();
            return;
        }
        if self.dispatch(ReaderCommand::DeleteAnnotation { id: id.to_string() }, cx) {
            self.close_popover(cx);
            cx.emit(ReaderHostEvent::Toast(crate::settings::tr("批注已删除", "Annotation deleted").into()));
        }
    }

    pub(crate) fn create_highlight(&mut self, anchor: TextAnchor, color: HighlightColor, note: String, edit: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dispatch(ReaderCommand::CreateHighlight { anchor: anchor.clone(), color, note }, cx) { return }
        self.selection.clear();
        if edit {
            let mut ids = highlights::overlapping(&self.engine.snapshot().annotations, &anchor);
            if let Some(created) = self.engine.snapshot().annotations.iter().filter(|a| !a.deleted && a.anchor == anchor).max_by_key(|a| (a.updated_at, a.created_at)).map(|a| a.id.clone()) {
                ids.retain(|id| id != &created);
                ids.insert(0, created);
            }
            if !ids.is_empty() { self.open_annotation_ids(ids, true, Some(window), cx); }
        }
        cx.notify();
    }

    fn citation(&self, quote: &str, chapter: &str) -> String {
        let title = self.title();
        format!("> {quote}\n\n—— 《{title}》{chapter}")
    }

    pub(crate) fn copy_anchor(&mut self, anchor: &TextAnchor, cx: &mut Context<Self>) {
        let chapter = self.current_chapter();
        let citation = self.citation(&anchor.exact_quote, chapter.as_ref().map_or("", |c| c.title.as_str()));
        cx.write_to_clipboard(ClipboardItem::new_string(citation));
        cx.emit(ReaderHostEvent::Toast(crate::settings::tr("引用已复制", "Quote copied").into()));
        self.selection.clear();
        cx.notify();
    }

    pub(crate) fn copy_annotation(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(annotation) = self.annotation(id) {
            let citation = self.citation(&annotation.quote, &annotation.chapter_title);
            cx.write_to_clipboard(ClipboardItem::new_string(citation));
            cx.emit(ReaderHostEvent::Toast(crate::settings::tr("引用已复制", "Quote copied").into()));
        }
    }

    pub(crate) fn open_annotation_note(&mut self, id: &str, cx: &mut Context<Self>) {
        self.flush_note(cx);
        if self.engine.snapshot().note_path.is_none() { self.dispatch(ReaderCommand::SyncNotesNow, cx); }
        if let Some(path) = self.engine.snapshot().note_path.clone() {
            cx.emit(ReaderHostEvent::OpenNote { note_path: path, ann_id: Some(id.to_string()) });
        } else {
            cx.emit(ReaderHostEvent::Toast(crate::settings::tr("读书笔记尚未生成", "The reading note has not been created yet").into()));
        }
    }

    fn toolbar(&self, mode: ReaderChromeMode, safe: SafeAreaInsets, cx: &mut Context<Self>) -> Div {
        let view_mode = self.engine.snapshot().view_mode;
        div().h(px((if mode == ReaderChromeMode::Compact { 48. } else { 52. }) + safe.top)).pt(px(safe.top)).flex_none().flex().items_center().gap(px(8.)).px(px(12.))
            .border_b_1().border_color(color::border()).bg(color::background()).font_family(crate::theme::ui_family())
            .child(Button::ghost("reader-toc-toggle").icon("list").selected(self.toc.open).on_click(cx.listener(|reader, _, _, cx| { reader.toc.open = !reader.toc.open; cx.notify(); })))
            .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().font_weight(FontWeight::MEDIUM).child(self.title().to_string()))
            .child(Segmented::new()
                .child(Segment::new("reader-scroll-mode", crate::settings::tr("滚动", "Scroll")).selected(view_mode == ViewMode::Scroll)
                    .on_click(cx.listener(|reader, _, window, cx| { window.focus(&reader.focus, cx); reader.set_view_mode(ViewMode::Scroll, cx); })))
                .child(Segment::new("reader-paged-mode", crate::settings::tr("分页", "Paged")).selected(view_mode == ViewMode::Paged)
                    .on_click(cx.listener(|reader, _, window, cx| { window.focus(&reader.focus, cx); reader.set_view_mode(ViewMode::Paged, cx); }))))
            .child(Button::ghost("reader-font-smaller").sized(ButtonSize::Sm).label("A−").on_click(cx.listener(|reader, _, window, cx| {
                window.focus(&reader.focus, cx);
                let mut typography = reader.engine.snapshot().typography.clone();
                typography.font_size = (typography.font_size - 1.).max(10.);
                reader.set_typography(typography, cx);
            })))
            .child(Button::ghost("reader-font-larger").sized(ButtonSize::Sm).label("A+").on_click(cx.listener(|reader, _, window, cx| {
                window.focus(&reader.focus, cx);
                let mut typography = reader.engine.snapshot().typography.clone();
                typography.font_size = (typography.font_size + 1.).min(40.);
                reader.set_typography(typography, cx);
            })))
            .child(Button::ghost("reader-close").icon("x").on_click(cx.listener(|reader, _, _, cx| { reader.close_popover(cx); cx.emit(ReaderHostEvent::Close); })))
    }

    fn book_fraction(&self) -> f32 {
        let snapshot = self.engine.snapshot();
        if snapshot.spine.is_empty() { return 0. }
        let chapter = match snapshot.view_mode {
            ViewMode::Scroll => self.scroll.fraction(),
            ViewMode::Paged => (self.paged.page as f32 / self.paged.pages.len().max(1) as f32).clamp(0., 1.),
        };
        ((snapshot.current_spine as f32 + chapter) / snapshot.spine.len() as f32).clamp(0., 1.)
    }

    fn book_track(&self, cx: &mut Context<Self>) -> Div {
        let snapshot = self.engine.snapshot();
        let counts = snapshot.spine.iter().map(|s| if Some(s.index) == snapshot.current_chapter.as_ref().map(|c| c.spine_index) { snapshot.current_chapter.as_ref().map_or(0, |c| c.blocks.len()) } else { 0 }).collect::<Vec<_>>();
        let ticks = progress::progress_ticks(&snapshot.annotations, snapshot.spine.len(), &counts);
        let weak = cx.weak_entity();
        progress_view::track(ticks, false, move |id, _window, cx| {
            let _ = weak.update(cx, |reader, cx| reader.open_at_annotation(id, cx));
        })
    }

    fn paged_footer(&self, cx: &mut Context<Self>) -> Div {
        let fraction = self.book_fraction();
        div().h(px(36.)).flex_none().flex().items_center().gap(px(12.)).px(px(16.)).border_t_1().border_color(color::border())
            .child(Button::ghost("reader-page-prev").sized(ButtonSize::Xs).icon("chevron-left").on_click(cx.listener(|reader, _, window, cx| { window.focus(&reader.focus, cx); reader.previous_page(cx); })))
            .child(div().text_size(px(crate::design::G.text_xs)).text_color(color::muted_foreground()).whitespace_nowrap()
                .child(format!("{} {}/{} · {:.0}%", crate::settings::tr("本章", "Chapter"), self.paged.page_group(), self.paged.page_group_count(), fraction * 100.)))
            .child(div().flex_1().child(self.book_track(cx)))
            .child(Button::ghost("reader-page-next").sized(ButtonSize::Xs).icon("chevron-right").on_click(cx.listener(|reader, _, window, cx| { window.focus(&reader.focus, cx); reader.next_page(cx); })))
    }
}

/// What stands in for an image that cannot be drawn: its alt text, or a plain notice.
fn image_placeholder(alt: &str, area: ImageBox) -> Div {
    let text = if alt.trim().is_empty() { crate::settings::tr("图片无法显示", "Image unavailable") } else { alt };
    div().w_full().max_w(px(area.width)).px(px(12.)).py(px(14.)).border_1().border_color(Theme::line_divider()).rounded(px(crate::design::R - 4.))
        .text_size(px(13.)).text_color(Theme::text_caption()).text_align(gpui::TextAlign::Center)
        .child(text.to_string())
}

impl Render for ReaderView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.compact.sync(window);
        let safe = self.compact.safe_area;
        let (body_w, body_h) = self.body_size(window, mode, safe);
        if let Some(chapter) = self.current_chapter() {
            self.scroll.sync_chapter(&chapter);
            if self.engine.snapshot().view_mode == ViewMode::Paged {
                let typography = self.engine.snapshot().typography.clone();
                self.paged.reflow(&chapter, &typography, body_w, body_h, &self.image_sizes(&chapter), window);
                if self.pending_last_page {
                    self.paged.go_to_last();
                    self.pending_last_page = false;
                    self.current_anchor = Some(self.paged.top_anchor(&chapter));
                }
            }
            if let Some(anchor) = self.pending_anchor.take() { self.restore_anchor(anchor); }
        }
        if let Some(popover) = &mut self.popover
            && let Some(bounds) = highlights::bounds_for_annotations(&self.engine.snapshot().annotations, &popover.ids, popover.current_id(), &self.hits)
        {
            popover.anchor = bounds;
            popover.resolved = true;
        }
        let is_paged = self.engine.snapshot().view_mode == ViewMode::Paged;
        // a key's scroll slides a frame at a time, and each frame asks for the next
        if !is_paged && self.scroll.step(Instant::now()) {
            self.current_anchor = Some(self.reading_anchor());
            window.request_animation_frame();
        }
        if is_paged { self.hits.borrow_mut().clear(); } else { self.prune_scroll_hits(); }
        let turn = if is_paged {
            self.page_anim.sample(Instant::now(), crate::phone::system().reduce_motion)
        } else {
            self.page_anim.cancel();
            None
        };
        let anim_frame = turn.map(|(outgoing, direction, progress)| {
            let layout = outgoing.layout;
            (outgoing, compute_frame(direction, progress, layout.column_width, layout.divider_width))
        });
        if anim_frame.is_some() { window.request_animation_frame(); }
        let body_inner = match self.engine.snapshot().view_mode {
            ViewMode::Scroll => list(self.scroll.list.clone(), cx.processor(Self::scroll_item)).size_full().into_any_element(),
            ViewMode::Paged => match anim_frame {
                Some((outgoing, frame)) => self.render_turn(&outgoing, &frame, window, cx),
                None => match self.current_chapter() {
                    Some(chapter) => self.render_spread(
                        &chapter,
                        &self.paged.pages,
                        &self.paged.measured,
                        self.paged.group(),
                        self.paged.layout,
                        self.next_chapter_label().as_deref(),
                        Some(&self.hits),
                        true,
                        window,
                        cx,
                    ),
                    None => div().size_full().into_any_element(),
                },
            },
        };
        let bounds_cell = self.body_bounds.clone();
        let weak_size = cx.weak_entity();
        let weak_anchor = cx.weak_entity();
        let hits_probe = self.hits.clone();
        let popover_probe = self.popover.as_ref()
            .filter(|p| !p.resolved)
            .map(|p| (p.ids.clone(), p.current_id().map(str::to_string), self.engine.snapshot().annotations.clone()));
        let size_probe = canvas(move |bounds, _, cx| {
            let prev = bounds_cell.get();
            let size_changed = prev.is_none_or(|p| {
                (f32::from(p.size.width) - f32::from(bounds.size.width)).abs() > 1.
                    || (f32::from(p.size.height) - f32::from(bounds.size.height)).abs() > 1.
            });
            let width_changed = prev.is_some_and(|p| (f32::from(p.size.width) - f32::from(bounds.size.width)).abs() > 1.);
            let origin_changed = prev.is_none_or(|p| {
                (f32::from(p.origin.x) - f32::from(bounds.origin.x)).abs() > 1.
                    || (f32::from(p.origin.y) - f32::from(bounds.origin.y)).abs() > 1.
            });
            if size_changed || origin_changed {
                bounds_cell.set(Some(bounds));
            }
            if size_changed {
                let _ = weak_size.update(cx, |reader, cx| {
                    reader.page_anim.cancel();
                    if width_changed && reader.engine.snapshot().view_mode == ViewMode::Scroll {
                        reader.scroll.cancel_glide();
                        reader.scroll.list.remeasure();
                    }
                    cx.notify();
                });
            }
        }, move |_, _, _, cx| {
            if let Some((ids, current, annotations)) = &popover_probe
                && highlights::bounds_for_annotations(annotations, ids, current.as_deref(), &hits_probe).is_some()
            {
                let _ = weak_anchor.update(cx, |_, cx| cx.notify());
            }
        }).absolute().inset_0();
        let body = div().relative().flex_1().min_h_0().w_full().overflow_hidden().child(size_probe).child(body_inner);
        let mut content = div().relative().flex_1().min_h_0().flex().flex_col().bg(Theme::bg_body()).text_color(Theme::text())
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(|reader, _, _, cx| {
                // the wheel (or a drag) has the list now: a glide on its way would fight it
                reader.scroll.cancel_glide();
                reader.current_anchor = Some(reader.reading_anchor());
                cx.notify();
            }))
            .child(body);
        if self.engine.snapshot().view_mode == ViewMode::Paged { content = content.child(self.paged_footer(cx)); }
        else { content = content.child(div().h(px(8.)).flex_none().px(px(12.)).child(self.book_track(cx))); }
        let chapter = self.current_chapter();
        let annotations = self.engine.snapshot().annotations.clone();
        let ticks = chapter.as_ref().map(|c| progress::chapter_ticks(&annotations, &c.href, c.blocks.len())).unwrap_or_default();
        if !ticks.is_empty() {
            let weak = cx.weak_entity();
            content = content.child(div().absolute().right_0().top_0().bottom_0().w(px(8.)).child(progress_view::track(ticks, true, move |id, _window, cx| {
                let _ = weak.update(cx, |reader, cx| reader.open_at_annotation(id, cx));
            })));
        }
        let mut root = div().relative().size_full().flex().bg(color::background())
            .track_focus(&self.focus).key_context("Reader")
            .on_key_down(cx.listener(Self::key_down));
        if self.toc.open {
            let mut toc = std::mem::take(&mut self.toc);
            let drawer = toc.render(self, mode, safe, cx);
            self.toc = toc;
            root = root.child(drawer);
        }
        root = root.child(div().relative().flex_1().min_w_0().h_full().flex().flex_col().child(self.toolbar(mode, safe, cx)).child(content));
        if let (Some(anchor), Some(bounds)) = (self.selection.anchor.clone(), self.selection.bar_bounds) {
            root = root.child(selection_ui::selection_bar(anchor, bounds, window, cx));
        }
        if let Some(popover) = self.popover.clone() {
            root = root.child(popover_view::annotation_popover(self, &popover, mode, safe, window, cx));
        }
        root
    }
}
