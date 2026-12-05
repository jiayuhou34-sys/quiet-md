use fdl_core::markdown::{self, Options};
use fdl_core::model::{Block, Document, RichText};
use fdl_core::store::{DocKind, Store};

#[test]
fn reader_callout_note_round_trips_through_markdown_editor() {
    let original = "\
---
book_id: \"bk_01j9x7k2\"
book_title: \"置身事内\"
---

## 第一章

> [!quote] 黄色摘录 · [回到原文](quiet://book/bk_01j9x7k2?ann=a1b2c3d4&color=yellow)
> 事权划分的三大理论。
>
> **批注**：重要框架。

这是用户在读书笔记里自己写的随笔。
";
    let (front, _) = markdown::front_matter(original);
    let mut doc = markdown::parse_file(original, "置身事内 · 读书笔记", None);
    let links = doc.links();
    assert!(links.iter().any(|l| l == "quiet://book/bk_01j9x7k2?ann=a1b2c3d4&color=yellow"), "deep link not parsed as clickable link: {links:?}");
    let last = doc.blocks.last_mut().expect("trailing user paragraph");
    last.text = RichText::plain("这是用户在读书笔记里修改后的随笔。");
    doc.blocks.push(Block::text("新增的一段读书心得。"));

    let written = markdown::write_file_with(&doc, front, &Options { original: Some(original), ..Default::default() }).text;
    assert!(written.starts_with("---\nbook_id: \"bk_01j9x7k2\"\nbook_title: \"置身事内\"\n---"), "frontmatter lost:\n{written}");
    assert!(written.contains("quiet://book/bk_01j9x7k2?ann=a1b2c3d4&color=yellow"), "deep link lost:\n{written}");
    assert!(written.contains("**批注**：重要框架。"), "annotation note lost:\n{written}");
    assert!(written.contains("事权划分的三大理论。"), "quote body lost:\n{written}");
    assert!(written.contains("这是用户在读书笔记里修改后的随笔。"), "edited paragraph missing:\n{written}");
    assert!(written.contains("新增的一段读书心得。"), "appended paragraph missing:\n{written}");

    // Even when the user edits the annotation note inside the callout itself, the quiet://book/ link survives write-back.
    let mut edited = markdown::parse_file(&written, "置身事内 · 读书笔记", None);
    let callout = edited.blocks.iter_mut().find(|b| matches!(b.kind, fdl_core::model::BlockKind::Callout { .. })).expect("callout block");
    callout.children.last_mut().expect("note child").text = RichText::plain("**批注**：补充了新的理解。");
    let rewritten = markdown::write_file_with(&edited, front, &Options { original: Some(&written), ..Default::default() }).text;
    assert!(rewritten.contains("quiet://book/bk_01j9x7k2?ann=a1b2c3d4&color=yellow"), "deep link lost after callout edit:\n{rewritten}");
}

#[test]
fn store_manages_epub_books_without_mutating_bytes() {
    let dir = std::env::temp_dir().join(format!("quiet-book-store-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    // Non-UTF-8 ZIP-like binary header to ensure store never tries to read .epub as UTF-8 text.
    let epub_bytes = b"PK\x03\x04\x14\x00\x00\x00\x00\x00\xff\xfe\xfdFAKE_EPUB_PAYLOAD".to_vec();
    let initial = dir.join("置身事内.epub");
    std::fs::write(&initial, &epub_bytes).unwrap();

    let mut store = Store::open_at(dir.clone()).unwrap();
    let entries = store.list();
    let book = entries.iter().find(|e| e.meta.kind == DocKind::Book).expect("epub listed");
    assert_eq!(book.title, "置身事内");
    assert_eq!(book.meta.rel, "置身事内.epub");
    assert_eq!(serde_json::to_string(&book.meta.kind).unwrap(), "\"book\"");
    assert_eq!(DocKind::Book.ext(false), "epub");
    let id = book.id.clone();

    // Never allow document save paths to overwrite the .epub file.
    let dummy = Document { title: RichText::plain("篡改"), ..Default::default() };
    assert!(store.save(&id, &dummy).is_err());
    assert!(store.save_editor(&id, &dummy).is_err());
    assert_eq!(std::fs::read(store.file_path(&id).unwrap()).unwrap(), epub_bytes);

    // Pin, rename, move into a folder, delete to trash, restore.
    store.set_pin(&id, Some(None)).unwrap();
    store.rename(&id, "置身事内（精校）").unwrap();
    let renamed = store.file_path(&id).unwrap();
    assert_eq!(renamed.file_name().unwrap(), "置身事内（精校）.epub");
    assert_eq!(std::fs::read(&renamed).unwrap(), epub_bytes);

    let folder = store.create_folder("书架", None).unwrap();
    store.set_parent(&id, Some(&folder)).unwrap();
    let moved = store.file_path(&id).unwrap();
    assert!(moved.ends_with("书架/置身事内（精校）.epub"));
    assert_eq!(std::fs::read(&moved).unwrap(), epub_bytes);

    store.delete(&id, None).unwrap();
    assert!(store.list().iter().all(|e| e.id != id));
    let trash = store.list_trash();
    assert!(trash.iter().any(|t| t.id == id && t.meta.kind == DocKind::Book));

    store.restore(&id).unwrap();
    let restored_entries = store.list();
    let restored = restored_entries.iter().find(|e| e.id == id).expect("restored book");
    assert_eq!(restored.meta.kind, DocKind::Book);
    assert_eq!(std::fs::read(store.file_path(&id).unwrap()).unwrap(), epub_bytes);

    let _ = std::fs::remove_dir_all(&dir);
}
