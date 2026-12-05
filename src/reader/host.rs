use crate::app::{SaveStatus, View, Workspace};
use crate::reader::{ReaderHostEvent, ReaderView};
use crate::shared_store::SharedStore;
use crate::store::{DocKind, Entry};
use crate::ui::ToastKind;
use fdl_core::vfs::PathExt as _;
use gpui::*;
use std::path::{Path, PathBuf};

impl Workspace {
    pub(crate) fn clear_reader(&mut self) {
        self.reader = None;
        self.reader_sub = None;
        self.reader_book = None;
    }

    pub(crate) fn reader_watch_path(&self, cx: &App) -> Option<PathBuf> {
        self.reader.as_ref().and_then(|r| r.read(cx).current_note_abs_path())
    }

    pub(crate) fn open_book(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (Ok((library_root, device_id)), Some(epub_path)) = (
            self.store.with(Some(id), |s| Ok((s.top_dir().to_path_buf(), s.device_id().to_string()))),
            self.store.file_path(id),
        ) else {
            self.show_toast_kind(ToastKind::Error, crate::settings::tr("打开电子书失败", "Opening the book failed"), cx);
            return false;
        };
        let reader = cx.new(|cx| ReaderView::open(library_root, epub_path.clone(), device_id, cx));
        self.reader_sub = Some(cx.subscribe_in(&reader, window, |this, _, ev: &ReaderHostEvent, window, cx| match ev {
            ReaderHostEvent::OpenNote { note_path, ann_id } => {
                let (p, a) = (note_path.clone(), ann_id.clone());
                cx.defer_in(window, move |w, window, cx| w.open_reader_note(p, a, window, cx));
            }
            ReaderHostEvent::Toast(msg) => this.show_toast_kind(ToastKind::Info, msg, cx),
            ReaderHostEvent::TitleChanged(title) => { window.set_window_title(title); cx.notify(); }
            ReaderHostEvent::Close => cx.defer_in(window, |w, window, cx| w.close_reader(window, cx)),
        }));
        if let Some(previous) = &self.current && self.document_peers(previous, window, cx).is_empty() {
            self.store.forget_loaded(previous);
        }
        self.editor = None;
        self.editor_sub = None;
        self.opening = None;
        self.downloading = None;
        self.reader = Some(reader.clone());
        self.reader_book = Some((id.to_string(), epub_path));
        self.current = Some(id.to_string());
        if !self.search_open && !cfg!(mobile) {
            let f = reader.focus_handle(cx);
            window.focus(&f, cx);
        }
        self.hold_visit(id);
        if let Some(m) = self.store.touch(id)
            && let Some(e) = self.entries.edit().iter_mut().find(|e| e.id == id)
        {
            e.meta.opened = m.opened;
        }
        self.schedule_view_state(cx);
        if self.store.set_active(id) { cx.defer(crate::settings::top_switched); }
        crate::quick_note::used(id, cx);
        self.nav.visit(id);
        self.sync_sub_pages(cx);
        self.status = SaveStatus::Idle;
        self.row_menu = None;
        self.doc_menu = false;
        self.doc_sub = None;
        cx.notify();
        true
    }

    pub(crate) fn close_reader(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.current.take();
        self.clear_reader();
        match id.as_deref().and_then(|id| self.entries.iter().find(|e| e.id == id)).and_then(|e| e.meta.parent.clone()) {
            Some(p) => { self.open_folder(&p, window, cx); }
            None => self.show_view(View::Default, cx),
        }
        cx.notify();
    }

    pub(crate) fn open_reader_note(&mut self, note_path: PathBuf, ann_id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.reader.as_ref().map(|r| r.read(cx).library_root().to_path_buf())
            .or_else(|| self.current.as_deref().and_then(|id| self.store.top_of(id)).and_then(|k| self.store.top_path(&k)));
        let abs = if note_path.is_absolute() { note_path.clone() } else if let Some(r) = &root { r.join(&note_path) } else { note_path.clone() };
        let rel = note_path.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
        self.entries.set(self.store.list());
        self.sort();
        self.sync_peers(cx, &self.entries, None);
        let canon = abs.fs_canonicalize().ok();
        let id = self.entries.iter().find(|e| {
            self.store.file_path(&e.id).is_some_and(|p| p == abs || (canon.is_some() && p.fs_canonicalize().ok() == canon))
                || (!e.meta.local() && e.meta.rel == rel && self.store.top_of(&e.id).and_then(|k| self.store.top_path(&k)).as_ref() == root.as_ref())
        }).map(|e| e.id.clone()).or_else(|| self.store.open_local(&abs).ok());
        let Some(id) = id else {
            self.show_toast_kind(ToastKind::Error, crate::settings::tr("未找到对应的读书笔记", "Could not find the reading note"), cx);
            return;
        };
        if self.try_open(&id, window, cx) && let Some(ann_id) = ann_id && let Some(ed) = self.editor.clone() {
            ed.update(cx, |e, cx| {
                if let Some(b) = ReaderView::find_annotation_block(&e.core.doc, &ann_id) { e.scroll_to_block(b, cx); }
            });
        }
    }

    pub(crate) fn open_book_link(&mut self, link: quiet_reader::NoteLink, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reader) = self.reader.clone() && reader.read(cx).book_id() == Some(&link.book_id) {
            self.view = View::Doc;
            reader.update(cx, |r, cx| r.open_at_annotation(link.ann_id, cx));
            cx.notify();
            return;
        }
        let mut roots = Vec::new();
        if let Some(r) = self.current.as_deref().and_then(|id| self.store.top_of(id)).and_then(|k| self.store.top_path(&k)) { roots.push(r); }
        for dir in self.store.top_dirs() { if !roots.contains(&dir) { roots.push(dir); } }
        let Some((root, epub_rel)) = ReaderView::resolve_book_rel_path(&roots, &link.book_id) else {
            self.show_toast_kind(ToastKind::Error, crate::settings::tr("未找到对应的电子书记录", "Could not find the book in the reader index"), cx);
            return;
        };
        let epub_path = root.join(&epub_rel);
        if let Some(reader) = self.reader.clone() && self.reader_book.as_ref().is_some_and(|(_, p)| *p == epub_path) {
            self.view = View::Doc;
            reader.update(cx, |r, cx| r.open_at_annotation(link.ann_id, cx));
            cx.notify();
            return;
        }
        let canon = epub_path.fs_canonicalize().ok();
        let find_id = |entries: &[Entry], store: &SharedStore| entries.iter().find(|e| e.meta.kind == DocKind::Book && (
            store.file_path(&e.id).is_some_and(|p| p == epub_path || (canon.is_some() && p.fs_canonicalize().ok() == canon))
                || (!e.meta.local() && e.meta.rel == epub_rel && store.top_of(&e.id).and_then(|k| store.top_path(&k)).as_deref() == Some(root.as_path()))
        )).map(|e| e.id.clone());
        let id = find_id(&self.entries, &self.store).or_else(|| {
            self.entries.set(self.store.list());
            self.sort();
            find_id(&self.entries, &self.store)
        });
        let Some(id) = id else {
            self.show_toast_kind(ToastKind::Error, crate::settings::tr("电子书文件已移走或删除", "The book file was moved or deleted"), cx);
            return;
        };
        if self.try_open(&id, window, cx) && let Some(reader) = self.reader.clone() {
            reader.update(cx, |r, cx| r.open_at_annotation(link.ann_id, cx));
        }
    }

    pub(crate) fn notify_reader_note_changed(&self, path: &Path, cx: &mut Context<Self>) {
        if let Some(reader) = self.reader.clone() && reader.read(cx).matches_note_path(path) {
            reader.update(cx, |r, cx| r.reload_external_notes(cx));
        }
        for peer in Self::other_workspaces(cx) {
            if let Some(reader) = peer.read(cx).reader.clone() && reader.read(cx).matches_note_path(path) {
                reader.update(cx, |r, cx| r.reload_external_notes(cx));
            }
        }
    }
}
