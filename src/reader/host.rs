use crate::app::{SaveStatus, View, Workspace};
use crate::reader::{ReaderHostEvent, ReaderView};
use crate::shared_store::SharedStore;
use crate::store::{DocKind, Entry};
use crate::ui::ToastKind;
use fdl_core::vfs::PathExt as _;
use gpui::*;
use std::path::{Path, PathBuf};

pub(crate) fn is_epub_path(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).and_then(fdl_core::shown::kind_of_name)
        .is_some_and(|(kind, _)| kind == DocKind::Book)
}

pub(crate) fn import_epub(store: &mut crate::store::Store, path: &Path, parent: Option<&str>) -> anyhow::Result<String> {
    store.import_book_in(path, parent)
}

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

    pub(crate) fn split_library_epubs(&mut self, paths: Vec<PathBuf>) -> (Vec<String>, Vec<PathBuf>) {
        let (mut ids, mut external) = (vec![], vec![]);
        let mut listed = false;
        let top_roots: Vec<PathBuf> = self.store.top_dirs().into_iter().filter_map(|d| d.fs_canonicalize().ok()).collect();
        for p in paths {
            if !is_epub_path(&p) { external.push(p); continue; }
            let Some(canon) = p.fs_canonicalize().ok() else { external.push(p); continue; };
            if !top_roots.iter().any(|r| canon.starts_with(r)) { external.push(p); continue; }
            let find = |entries: &[Entry], store: &SharedStore| entries.iter().find(|e| e.meta.kind == DocKind::Book
                && store.file_path(&e.id).and_then(|f| f.fs_canonicalize().ok()).as_ref() == Some(&canon)).map(|e| e.id.clone());
            let found = find(&self.entries, &self.store).or_else(|| {
                if !listed {
                    self.entries.set(self.store.list());
                    self.sort();
                    listed = true;
                }
                find(&self.entries, &self.store)
            });
            match found { Some(id) => ids.push(id), None => external.push(p) }
        }
        (ids, external)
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

    pub(crate) fn book_card_cover(&self, e: &Entry, pad: f32, cx: Option<&mut Context<Self>>) -> Div {
        let cover = self.store.file_path(&e.id).and_then(|p| match cx {
            Some(cx) => crate::reader::cover::request_cover(&p, cx),
            None => crate::reader::cover::peek_or_queue(&p),
        });
        let title = crate::settings::display_title(&e.title);
        crate::reader::cover::render_card_cover(cover.as_ref(), &title, pad <= 14.)
    }

    pub(crate) fn book_list_icon(&self, e: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let cover = self.store.file_path(&e.id).and_then(|p| crate::reader::cover::request_cover(&p, cx));
        crate::reader::cover::render_list_thumb(cover.as_ref())
    }

    pub(crate) fn book_sidebar_icon(&self, e: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let cover = self.store.file_path(&e.id).and_then(|p| crate::reader::cover::request_cover(&p, cx));
        crate::reader::cover::render_sidebar_thumb(cover.as_ref(), crate::design::touch())
    }

    pub(crate) fn flush_book_covers(&self, cx: &mut Context<Self>) {
        crate::reader::cover::flush_pending(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{import_epub, is_epub_path};
    use crate::store::{DocKind, Store};
    use std::path::Path;

    fn sample_epub_bytes(tag: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0x50, 0x4b, 0x03, 0x04, 0x14, 0x00, 0x00, 0x00, 0xff, 0xfe, 0x00, 0x80];
        bytes.extend_from_slice(b"application/epub+zip");
        bytes.extend_from_slice(tag);
        bytes
    }

    #[test]
    fn epub_path_detection_handles_case_unicode_and_invalid_names() {
        for ok in ["book.epub", "BOOK.EPUB", "sub/三体 典藏版.Epub", "a.b.ePuB"] {
            assert!(is_epub_path(Path::new(ok)), "{ok}");
        }
        for bad in [".epub", "book.epub.zip", "notes.md", "doc.xml", "noext"] {
            assert!(!is_epub_path(Path::new(bad)), "{bad}");
        }
    }

    #[test]
    fn epub_import_copies_bytes_verbatim_deduplicates_and_supports_subfolders() {
        let tmp = fdl_core::vfs::temp_dir().join(format!("quiet-epub-import-{}", uuid::Uuid::new_v4()));
        let src_dir = tmp.join("src");
        let lib_dir = tmp.join("lib");
        std::fs::create_dir_all(&src_dir).unwrap();
        let src_lower = src_dir.join("三体 典藏版.epub");
        let src_upper = src_dir.join("三体 典藏版.EPUB");
        let bytes1 = sample_epub_bytes(b"edition-1");
        let bytes2 = sample_epub_bytes(b"edition-2");
        std::fs::write(&src_lower, &bytes1).unwrap();
        let mut store = Store::open_at(lib_dir.clone()).unwrap();

        let id1 = crate::transfer::import_file(&mut store, &src_lower, None).unwrap();
        let path1 = store.file_path(&id1).unwrap();
        assert_eq!(path1.file_name().unwrap(), "三体 典藏版.epub");
        assert_eq!(std::fs::read(&path1).unwrap(), bytes1);
        assert_eq!(store.kind(&id1), DocKind::Book);

        // Second import with same name deduplicates with ` (2)` and never touches the first copy or source.
        std::fs::write(&src_upper, &bytes2).unwrap();
        let id2 = crate::transfer::import_file(&mut store, &src_upper, None).unwrap();
        let path2 = store.file_path(&id2).unwrap();
        assert_eq!(path2.file_name().unwrap(), "三体 典藏版 (2).epub");
        assert_eq!(std::fs::read(&path2).unwrap(), bytes2);
        assert_eq!(std::fs::read(&path1).unwrap(), bytes1);
        assert_eq!(std::fs::read(&src_upper).unwrap(), bytes2);

        // Subfolder import lands inside the target folder and deduplicates independently.
        let folder = store.create_folder("书架", None).unwrap();
        let id3 = import_epub(&mut store, &src_upper, Some(&folder)).unwrap();
        let path3 = store.file_path(&id3).unwrap();
        assert!(path3.ends_with(Path::new("书架").join("三体 典藏版.epub")));
        assert_eq!(std::fs::read(&path3).unwrap(), bytes2);

        // Reloading the store from disk lists all imported books as DocKind::Book.
        let mut reopened = Store::open_at(lib_dir.clone()).unwrap();
        let books: Vec<_> = reopened.list().into_iter().filter(|e| e.meta.kind == DocKind::Book).collect();
        assert_eq!(books.len(), 3);
        assert!(books.iter().any(|e| e.title == "三体 典藏版" && e.meta.parent.is_none()));
        assert!(books.iter().any(|e| e.title == "三体 典藏版 (2)" && e.meta.parent.is_none()));
        assert!(books.iter().any(|e| e.title == "三体 典藏版" && e.meta.parent.as_deref() == Some(folder.as_str())));

        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn epub_coexists_with_markdown_xml_csv_in_batch_and_folder_imports() {
        let tmp = fdl_core::vfs::temp_dir().join(format!("quiet-epub-mix-{}", uuid::Uuid::new_v4()));
        let src = tmp.join("incoming");
        let shelf = src.join("读物/科幻");
        std::fs::create_dir_all(&shelf).unwrap();
        let epub_bytes = sample_epub_bytes(b"folder-book");
        std::fs::write(src.join("note.md"), "# Note\n\nhello\n").unwrap();
        std::fs::write(src.join("page.xml"), "<doc><title>XML Page</title><body><p>hi</p></body></doc>").unwrap();
        std::fs::write(src.join("data.csv"), "a,b\n1,2\n").unwrap();
        std::fs::write(src.join("loose.EPUB"), &epub_bytes).unwrap();
        std::fs::write(shelf.join("Deep Book.EPUB"), &epub_bytes).unwrap();
        std::fs::write(shelf.join("notes.md"), "inside folder").unwrap();

        let mut store = Store::open_at(tmp.join("lib")).unwrap();
        let paths = vec![
            src.join("note.md"),
            src.join("page.xml"),
            src.join("data.csv"),
            src.join("loose.EPUB"),
            src.join("读物"),
        ];
        let _ = store.batch(|s| crate::transfer::import_all(s, &paths, None)).unwrap();
        let entries = store.list();
        assert!(entries.iter().any(|e| e.title == "note" && e.meta.markdown));
        assert!(entries.iter().any(|e| e.title == "XML Page" && e.meta.kind == DocKind::Doc && !e.meta.markdown));
        assert!(entries.iter().any(|e| e.title == "data" && e.meta.kind == DocKind::Table));
        let loose = entries.iter().find(|e| e.title == "loose" && e.meta.kind == DocKind::Book).unwrap();
        assert_eq!(std::fs::read(store.file_path(&loose.id).unwrap()).unwrap(), epub_bytes);
        let deep = entries.iter().find(|e| e.title == "Deep Book" && e.meta.kind == DocKind::Book).unwrap();
        let deep_path = store.file_path(&deep.id).unwrap();
        assert!(deep_path.ends_with(Path::new("读物").join("科幻").join("Deep Book.epub")));
        assert_eq!(std::fs::read(&deep_path).unwrap(), epub_bytes);
        assert!(crate::transfer::import_list().iter().any(|(id, ..)| *id == "import-epub"));

        let _ = std::fs::remove_dir_all(tmp);
    }
}
