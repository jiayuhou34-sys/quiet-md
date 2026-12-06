use quiet_reader::{
    Annotation, AnnotationSyncRecord, BookFs, BookId, BookIndexEntry, BookMeta, BookProgress,
    BookSidecarMeta, DeviceAnnotations, HighlightColor, MemBookFs, NoteSyncBaseline, NoteSyncConfig,
    NoteSyncEngine, ReaderStore, TextAnchor,
};
use std::path::{Path, PathBuf};

const NOW: i64 = 1_800_000_000_000;

fn annotation(book_id: &BookId, id: &str, chapter: &str, spine: usize, start: usize) -> Annotation {
    Annotation {
        id: id.into(),
        book_id: book_id.clone(),
        anchor: TextAnchor {
            spine_href: format!("OEBPS/ch{spine}.xhtml"),
            start_block: 1,
            start_utf8: start,
            end_block: 1,
            end_utf8: start + 6,
            exact_quote: format!("摘录 {id}"),
            ..Default::default()
        },
        chapter_title: chapter.into(),
        spine_order: spine,
        color: HighlightColor::Yellow,
        quote: format!("摘录 {id}"),
        note: format!("原始批注 {id}"),
        tags: vec![],
        created_at: NOW - 1_000,
        updated_at: NOW - 1_000,
        note_updated_at: NOW - 1_000,
        deleted: false,
    }
}

fn book_meta(title: &str) -> BookMeta {
    BookMeta { title: title.into(), authors: vec!["作者".into()], ..Default::default() }
}

fn sidecar(book_id: &BookId, title: &str) -> BookSidecarMeta {
    BookSidecarMeta {
        book_id: book_id.clone(),
        title: title.into(),
        authors: vec!["作者".into()],
        progress: Some(BookProgress { spine_index: 2, fraction: 0.34, updated_at: NOW, ..Default::default() }),
        updated_at: NOW,
        ..Default::default()
    }
}

fn baseline(book_id: &BookId) -> NoteSyncBaseline {
    NoteSyncBaseline { book_id: book_id.clone(), ..Default::default() }
}

fn engine(fs: &MemBookFs) -> NoteSyncEngine<MemBookFs> {
    NoteSyncEngine::new(fs.clone(), PathBuf::from("/lib"), NoteSyncConfig::default())
}

fn write_note(fs: &MemBookFs, rel: &Path, content: &str) {
    fs.write_atomic_str(&Path::new("/lib").join(rel), content).unwrap();
}

#[test]
fn moved_epub_recovers_book_id_and_annotations_by_fingerprint() {
    let fs = MemBookFs::new();
    let bytes = vec![0x5a; 70_000];
    fs.write(Path::new("/lib/书架/旧名字.epub"), &bytes).unwrap();
    let store = ReaderStore::new(fs.clone(), PathBuf::from("/lib"), "mac");
    let first = store.register_or_find_book("书架/旧名字.epub", &bytes, bytes.len() as u64, "置身事内").unwrap();
    let mut ann = annotation(&first.book_id, "a1", "第一章", 1, 4);
    ann.note = "不能丢失的批注".into();
    store.upsert_annotation(ann).unwrap();
    store.save_meta(&sidecar(&first.book_id, "置身事内")).unwrap();

    fs.write(Path::new("/lib/移动后/新名字.epub"), &bytes).unwrap();
    fs.remove_file(Path::new("/lib/书架/旧名字.epub")).unwrap();
    let recovered = store.register_or_find_book("移动后/新名字.epub", &bytes, bytes.len() as u64, "置身事内").unwrap();

    assert_eq!(recovered.book_id, first.book_id);
    assert_eq!(recovered.epub_rel_path, "移动后/新名字.epub");
    assert_eq!(store.load_index().unwrap().len(), 1);
    let annotations = store.load_annotations(&first.book_id).unwrap();
    assert_eq!(annotations.len(), 1);
    assert_eq!(annotations[0].note, "不能丢失的批注");
    assert_eq!(store.load_meta(&first.book_id).unwrap().unwrap().title, "置身事内");
    assert_eq!(fs.read(Path::new("/lib/移动后/新名字.epub")).unwrap(), bytes);
}

#[test]
fn device_shards_merge_note_and_metadata_independently_and_restore_tombstone() {
    let fs = MemBookFs::new();
    let store = ReaderStore::new(fs, PathBuf::from("/lib"), "mac");
    let id = BookId::new("bk_merge");
    let original = annotation(&id, "a1", "第一章", 1, 0);
    store.save_device_annotations(&id, &DeviceAnnotations { device_id: "phone".into(), annotations: vec![original.clone()], updated_at: NOW }).unwrap();

    let mut metadata_newer = original.clone();
    metadata_newer.color = HighlightColor::Blue;
    metadata_newer.quote = "其他设备更新的元数据".into();
    metadata_newer.updated_at = NOW + 20;
    store.save_device_annotations(&id, &DeviceAnnotations { device_id: "tablet".into(), annotations: vec![metadata_newer], updated_at: NOW + 20 }).unwrap();

    let mut note_newer = original;
    note_newer.note = "正文独立时间戳较新的批注".into();
    note_newer.note_updated_at = NOW + 30;
    store.save_device_annotations(&id, &DeviceAnnotations { device_id: "mac".into(), annotations: vec![note_newer], updated_at: NOW + 30 }).unwrap();

    let merged = store.load_annotations(&id).unwrap();
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].color, HighlightColor::Blue);
    assert_eq!(merged[0].quote, "其他设备更新的元数据");
    assert_eq!(merged[0].note, "正文独立时间戳较新的批注");

    let deleted = store.soft_delete_annotation(&id, "a1", NOW + 40).unwrap().unwrap();
    assert!(deleted.deleted);
    assert!(store.load_annotations(&id).unwrap()[0].deleted);
    let restored = store.restore_annotation(&id, "a1", NOW + 50).unwrap().unwrap();
    assert!(!restored.deleted);
    assert_eq!(restored.note, "正文独立时间戳较新的批注");
    assert!(!store.load_annotations(&id).unwrap()[0].deleted);
}

#[test]
fn push_allocates_note_paths_and_suffixes_duplicate_book_titles() {
    let fs = MemBookFs::new();
    let store = ReaderStore::new(fs.clone(), PathBuf::from("/lib"), "mac");
    let sync = engine(&fs);
    let first = store.register_or_find_book("书架/a.epub", b"first", 5, "同名书").unwrap();
    let second = store.register_or_find_book("书架/b.epub", b"second", 6, "同名书").unwrap();

    let mut first_baseline = baseline(&first.book_id);
    let first_outcome = sync.push_to_markdown(&book_meta("同名书"), &sidecar(&first.book_id, "同名书"), "书架/a.epub", &[], &mut first_baseline).unwrap();
    let mut second_baseline = baseline(&second.book_id);
    let second_outcome = sync.push_to_markdown(&book_meta("同名书"), &sidecar(&second.book_id, "同名书"), "书架/b.epub", &[], &mut second_baseline).unwrap();

    assert_eq!(first_outcome.note_path, PathBuf::from("读书笔记/同名书/同名书 · 读书笔记.md"));
    assert_eq!(second_outcome.note_path, PathBuf::from("读书笔记/同名书 (2)/同名书 (2) · 读书笔记.md"));
    assert!(fs.exists(&Path::new("/lib").join(&first_outcome.note_path)));
    assert!(fs.exists(&Path::new("/lib").join(&second_outcome.note_path)));
    let index = store.load_index().unwrap();
    assert_eq!(index.iter().find(|e| e.book_id == second.book_id).unwrap().note_rel_path.as_deref(), Some("读书笔记/同名书 (2)/同名书 (2) · 读书笔记.md"));
    let second_text = fs.read_to_string(&Path::new("/lib").join(&second_outcome.note_path)).unwrap();
    assert!(second_text.contains(&format!("book_id: \"{}\"", second.book_id)));
}

#[test]
fn push_sorts_annotations_and_preserves_all_handwritten_markdown() {
    let fs = MemBookFs::new();
    let store = ReaderStore::new(fs.clone(), PathBuf::from("/lib"), "mac");
    let sync = engine(&fs);
    let entry = store.register_or_find_book("书架/test.epub", b"book", 4, "测试书").unwrap();
    let id = entry.book_id;
    let late = annotation(&id, "late", "第一章", 1, 30);
    let early = annotation(&id, "early", "第一章", 1, 10);
    let second_chapter = annotation(&id, "second", "第二章", 2, 0);
    let mut base = baseline(&id);
    let outcome = sync.push_to_markdown(&book_meta("测试书"), &sidecar(&id, "测试书"), "书架/test.epub", &[late.clone(), second_chapter.clone(), early.clone()], &mut base).unwrap();
    let path = Path::new("/lib").join(&outcome.note_path);

    let original = fs.read_to_string(&path).unwrap();
    let handwritten = original.replacen("\n---\n", "\ncustom_field: \"keep me\"\n---\n", 1);
    let mut handwritten = handwritten.replacen("## 第一章", "全书总评：[[索引笔记]]\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n## 第一章", 1);
    handwritten.push_str("\n文末自由写作\n\n```rust\nfn untouched() {}\n```\n");
    let late_pos = handwritten.find("quiet://book/").unwrap();
    assert!(handwritten[..late_pos].contains("ann=early") || handwritten.find("ann=early").unwrap() < handwritten.find("ann=late").unwrap());
    write_note(&fs, &outcome.note_path, &handwritten);

    let added = annotation(&id, "middle", "第一章", 1, 20);
    let mut deleted = second_chapter;
    deleted.deleted = true;
    deleted.updated_at = NOW + 1;
    let final_annotations = vec![late, early, added, deleted];
    let outcome2 = sync.push_to_markdown(&book_meta("测试书"), &sidecar(&id, "测试书"), "书架/test.epub", &final_annotations, &mut base).unwrap();
    assert_eq!(outcome2.added, 1, "{outcome2:?}\n{handwritten}");
    assert_eq!(outcome2.removed, 1);
    let synced = fs.read_to_string(&path).unwrap();
    assert!(synced.contains("custom_field: \"keep me\"\n"));
    assert!(synced.contains("全书总评：[[索引笔记]]\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n"));
    assert!(synced.contains("\n文末自由写作\n\n```rust\nfn untouched() {}\n```\n"));
    let early_pos = synced.find("ann=early").unwrap();
    let middle_pos = synced.find("ann=middle").unwrap();
    let late_pos = synced.find("ann=late").unwrap();
    assert!(early_pos < middle_pos && middle_pos < late_pos);
    assert!(!synced.contains("ann=second"));
    assert!(synced.contains("## 第二章"));
    assert!(!synced.contains("<!--"));

    let before_noop = synced;
    let noop = sync.push_to_markdown(&book_meta("测试书"), &sidecar(&id, "测试书"), "书架/test.epub", &final_annotations, &mut base).unwrap();
    assert!(noop.skipped_unchanged);
    assert_eq!(fs.read_to_string(&path).unwrap(), before_noop);
}

#[test]
fn pull_applies_note_color_and_callout_deletion_to_sidecar_model() {
    let fs = MemBookFs::new();
    let sync = engine(&fs);
    let id = BookId::new("bk_pull");
    let first = annotation(&id, "first", "第一章", 1, 0);
    let second = annotation(&id, "second", "第一章", 1, 20);
    let mut annotations = vec![first, second];
    let mut base = baseline(&id);
    let outcome = sync.push_to_markdown(&book_meta("测试书"), &sidecar(&id, "测试书"), "书架/test.epub", &annotations, &mut base).unwrap();
    let path = Path::new("/lib").join(&outcome.note_path);
    let mut text = fs.read_to_string(&path).unwrap();
    let parsed = sync.parse_markdown_note(&text).unwrap();
    let target = parsed.callouts.iter().find(|c| c.link.ann_id == "first").unwrap();
    let block = text[target.byte_range.0..target.byte_range.1].to_string();
    let edited = block
        .replace("color=yellow", "color=green")
        .replace("**批注**：原始批注 first", "**批注**：磁盘批注\n>\n> 第二段");
    text.replace_range(target.byte_range.0..target.byte_range.1, &edited);
    let parsed = sync.parse_markdown_note(&text).unwrap();
    let removed = parsed.callouts.iter().find(|c| c.link.ann_id == "second").unwrap();
    text.replace_range(removed.byte_range.0..removed.byte_range.1, "");
    fs.write_atomic_str(&path, &text).unwrap();

    let pulled = sync.pull_from_markdown(&outcome.note_path, &mut annotations, &mut base, NOW + 100).unwrap();
    assert_eq!(pulled.pulled_from_disk, 2);
    let first = annotations.iter().find(|a| a.id == "first").unwrap();
    assert_eq!(first.note, "磁盘批注\n\n第二段");
    assert_eq!(first.color, HighlightColor::Green);
    assert_eq!(first.note_updated_at, NOW + 100);
    assert!(annotations.iter().find(|a| a.id == "second").unwrap().deleted);
    assert!(!base.records.contains_key("second"));
}

#[test]
fn pull_after_push_is_a_noop_without_rewriting_note_or_baseline() {
    let fs = MemBookFs::new();
    let sync = engine(&fs);
    let id = BookId::new("bk_loop");
    let mut annotations = vec![annotation(&id, "a1", "第一章", 1, 0)];
    let mut base = baseline(&id);
    let outcome = sync.push_to_markdown(&book_meta("测试书"), &sidecar(&id, "测试书"), "书架/test.epub", &annotations, &mut base).unwrap();
    let path = Path::new("/lib").join(&outcome.note_path);
    let baseline_path = PathBuf::from("/lib/.quiet/reader/bk_loop/sync_state.json");
    let note_before = fs.read(&path).unwrap();
    let baseline_before = fs.read(&baseline_path).unwrap();
    let note_mtime = fs.modified_ms(&path).unwrap();
    let baseline_mtime = fs.modified_ms(&baseline_path).unwrap();
    let annotations_before = annotations.clone();

    let pulled = sync.pull_from_markdown(&outcome.note_path, &mut annotations, &mut base, NOW + 100).unwrap();
    assert!(pulled.skipped_unchanged);
    assert_eq!(pulled.pulled_from_disk, 0);
    assert!(pulled.conflicts.is_empty());
    assert_eq!(annotations, annotations_before);
    assert_eq!(fs.read(&path).unwrap(), note_before);
    assert_eq!(fs.read(&baseline_path).unwrap(), baseline_before);
    assert_eq!(fs.modified_ms(&path).unwrap(), note_mtime);
    assert_eq!(fs.modified_ms(&baseline_path).unwrap(), baseline_mtime);
}

#[test]
fn concurrent_note_edits_keep_both_versions_and_report_conflict() {
    let fs = MemBookFs::new();
    let sync = engine(&fs);
    let id = BookId::new("bk_conflict");
    let mut annotations = vec![annotation(&id, "a1", "第一章", 1, 0)];
    let mut base = baseline(&id);
    let outcome = sync.push_to_markdown(&book_meta("测试书"), &sidecar(&id, "测试书"), "书架/test.epub", &annotations, &mut base).unwrap();
    let path = Path::new("/lib").join(&outcome.note_path);
    let text = fs.read_to_string(&path).unwrap().replace("原始批注 a1", "磁盘上的并发修改");
    fs.write_atomic_str(&path, &text).unwrap();
    annotations[0].note = "阅读器里的并发修改".into();
    annotations[0].note_updated_at = NOW - 10;
    annotations[0].updated_at = NOW - 10;

    let pulled = sync.pull_from_markdown(&outcome.note_path, &mut annotations, &mut base, NOW + 100).unwrap();
    assert_eq!(pulled.conflicts.len(), 1);
    assert_eq!(pulled.conflicts[0].ann_id, "a1");
    assert!(annotations[0].note.contains("磁盘上的并发修改"));
    assert!(annotations[0].note.contains("---\n[另一端修改备份]\n阅读器里的并发修改"));
    assert!(!base.records["a1"].synced_note_hash.is_empty());
}

#[test]
fn multiline_markdown_and_special_titles_roundtrip_and_tolerate_prefixless_notes() {
    let fs = MemBookFs::new();
    let sync = engine(&fs);
    let id = BookId::new("bk_edge");
    let mut ann = annotation(&id, "edge", "第一章", 1, 0);
    ann.quote = "第一行\n第二行 > 原文".into();
    ann.note = "第一段\n\n> 批注中的引用\n\n```rust\nlet x = \">\";\n```".into();
    let block = NoteSyncEngine::<MemBookFs>::format_annotation_callout(&ann).unwrap();
    let parsed = sync.parse_markdown_note(&block).unwrap();
    assert_eq!(parsed.callouts.len(), 1);
    assert_eq!(parsed.callouts[0].quote, ann.quote);
    assert_eq!(parsed.callouts[0].note, ann.note);

    let prefixless = block.replace("> **批注**：第一段", "> 第一段");
    let parsed = sync.parse_markdown_note(&prefixless).unwrap();
    assert_eq!(parsed.callouts[0].note, ann.note);

    let special = sync.default_note_rel_path(" A/B:C*?\"<>| ");
    assert_eq!(special, PathBuf::from("读书笔记/A_B_C______/A_B_C______ · 读书笔记.md"));
    let mut base = baseline(&id);
    let outcome = sync.push_to_markdown(&book_meta("A/B:C?"), &sidecar(&id, "A/B:C?"), "书架/a.epub", &[ann], &mut base).unwrap();
    assert_eq!(outcome.note_path, PathBuf::from("读书笔记/A_B_C_/A_B_C_ · 读书笔记.md"));
    let text = fs.read_to_string(&Path::new("/lib").join(&outcome.note_path)).unwrap();
    assert!(text.contains("book_path: \"../../书架/a.epub\""));
    assert!(text.contains("progress: \"34%\""));
}

#[test]
fn baseline_records_and_index_survive_json_roundtrip() {
    let fs = MemBookFs::new();
    let store = ReaderStore::new(fs, PathBuf::from("/lib"), "mac");
    let id = BookId::new("bk_json");
    let entry = BookIndexEntry { book_id: id.clone(), epub_rel_path: "书架/a.epub".into(), head_sha256: "abc".into(), file_size: 3, note_rel_path: None, title: "A".into(), updated_at: NOW };
    store.save_index(std::slice::from_ref(&entry)).unwrap();
    assert_eq!(store.load_index().unwrap(), vec![entry]);
    assert!(store.load_meta(&id).unwrap().is_none());
    assert!(store.load_sync_baseline(&id).unwrap().is_none());
    assert!(store.load_annotations(&id).unwrap().is_empty());
    assert_eq!(store.load_device_annotations(&id).unwrap().device_id, "mac");

    let mut base = baseline(&id);
    base.records.insert("a1".into(), AnnotationSyncRecord { ann_id: "a1".into(), synced_note_hash: "hash".into(), synced_color: HighlightColor::Pink, last_sync_at: NOW });
    store.save_sync_baseline(&base).unwrap();
    assert_eq!(store.load_sync_baseline(&id).unwrap(), Some(base));
}

#[test]
fn blank_lines_in_quote_are_not_mistaken_for_prefixless_note() {
    let fs = MemBookFs::new();
    let sync = engine(&fs);
    let id = BookId::new("bk_blank_quote");
    let mut ann = annotation(&id, "a1", "第一章", 1, 0);
    ann.quote = "原文第一段\n\n原文第二段".into();
    ann.note.clear();
    let mut annotations = vec![ann];
    let mut base = baseline(&id);
    let outcome = sync.push_to_markdown(&book_meta("测试书"), &sidecar(&id, "测试书"), "书架/test.epub", &annotations, &mut base).unwrap();
    let path = Path::new("/lib").join(&outcome.note_path);
    let text = fs.read_to_string(&path).unwrap().replacen("## 第一章", "章节小结\n\n## 第一章", 1);
    fs.write_atomic_str(&path, &text).unwrap();
    let pulled = sync.pull_from_markdown(&outcome.note_path, &mut annotations, &mut base, NOW + 100).unwrap();
    assert_eq!(pulled.pulled_from_disk, 0);
    assert_eq!(annotations[0].note, "");

    let parsed = sync.parse_markdown_note(&text).unwrap();
    let range = parsed.callouts[0].byte_range;
    let mut edited = text.clone();
    edited.replace_range(range.0..range.1, &text[range.0..range.1].replace("> 原文第二段", "> 原文第二段\n>\n> 直接新增批注"));
    fs.write_atomic_str(&path, &edited).unwrap();
    sync.pull_from_markdown(&outcome.note_path, &mut annotations, &mut base, NOW + 200).unwrap();
    assert_eq!(annotations[0].note, "直接新增批注");
}

#[test]
fn expired_tombstone_still_suppresses_older_live_device_copy() {
    let fs = MemBookFs::new();
    let store = ReaderStore::new(fs, PathBuf::from("/lib"), "mac");
    let id = BookId::new("bk_expired_merge");
    let mut old_live = annotation(&id, "a1", "第一章", 1, 0);
    old_live.updated_at = 1;
    old_live.note_updated_at = 1;
    let mut expired_delete = old_live.clone();
    expired_delete.deleted = true;
    expired_delete.updated_at = 2;
    expired_delete.note_updated_at = 2;
    store.save_device_annotations(&id, &DeviceAnnotations { device_id: "a-old".into(), annotations: vec![old_live], updated_at: 1 }).unwrap();
    store.save_device_annotations(&id, &DeviceAnnotations { device_id: "b-deleted".into(), annotations: vec![expired_delete], updated_at: 2 }).unwrap();

    assert!(store.load_annotations(&id).unwrap().is_empty());
}

#[test]
fn second_pull_does_not_discard_pending_conflict_backup() {
    let fs = MemBookFs::new();
    let sync = engine(&fs);
    let id = BookId::new("bk_conflict_twice");
    let mut annotations = vec![annotation(&id, "a1", "第一章", 1, 0)];
    let mut base = baseline(&id);
    let outcome = sync.push_to_markdown(&book_meta("测试书"), &sidecar(&id, "测试书"), "书架/test.epub", &annotations, &mut base).unwrap();
    let path = Path::new("/lib").join(&outcome.note_path);
    let disk = fs.read_to_string(&path).unwrap().replace("原始批注 a1", "M");
    fs.write_atomic_str(&path, &disk).unwrap();
    annotations[0].note = "S".into();
    annotations[0].note_updated_at = NOW + 50;
    annotations[0].updated_at = NOW + 50;
    sync.pull_from_markdown(&outcome.note_path, &mut annotations, &mut base, NOW + 100).unwrap();
    let merged = annotations[0].note.clone();
    assert!(merged.contains('M') && merged.contains('S'));

    let disk = fs.read_to_string(&path).unwrap().replacen("## 第一章", "其他手写修改\n\n## 第一章", 1);
    fs.write_atomic_str(&path, &disk).unwrap();
    sync.pull_from_markdown(&outcome.note_path, &mut annotations, &mut base, NOW + 200).unwrap();

    assert_eq!(annotations[0].note, merged);
    assert!(annotations[0].note.contains("[另一端修改备份]\nS"));
}

#[test]
fn second_pull_does_not_roll_back_unpushed_reader_note() {
    let fs = MemBookFs::new();
    let sync = engine(&fs);
    let id = BookId::new("bk_unpushed_reader");
    let mut annotations = vec![annotation(&id, "a1", "第一章", 1, 0)];
    let mut base = baseline(&id);
    let outcome = sync.push_to_markdown(&book_meta("测试书"), &sidecar(&id, "测试书"), "书架/test.epub", &annotations, &mut base).unwrap();
    let path = Path::new("/lib").join(&outcome.note_path);
    annotations[0].note = "S".into();
    annotations[0].note_updated_at = NOW + 50;
    annotations[0].updated_at = NOW + 50;

    let disk = fs.read_to_string(&path).unwrap().replacen("## 第一章", "第一次其他修改\n\n## 第一章", 1);
    fs.write_atomic_str(&path, &disk).unwrap();
    sync.pull_from_markdown(&outcome.note_path, &mut annotations, &mut base, NOW + 100).unwrap();
    assert_eq!(annotations[0].note, "S");
    let disk = fs.read_to_string(&path).unwrap().replacen("## 第一章", "第二次其他修改\n\n## 第一章", 1);
    fs.write_atomic_str(&path, &disk).unwrap();
    sync.pull_from_markdown(&outcome.note_path, &mut annotations, &mut base, NOW + 200).unwrap();

    assert_eq!(annotations[0].note, "S");
}

#[test]
fn unpushed_new_annotation_is_not_deleted_by_second_pull() {
    let fs = MemBookFs::new();
    let sync = engine(&fs);
    let id = BookId::new("bk_unpushed_new");
    let mut annotations = vec![];
    let mut base = baseline(&id);
    let outcome = sync.push_to_markdown(&book_meta("测试书"), &sidecar(&id, "测试书"), "书架/test.epub", &annotations, &mut base).unwrap();
    let path = Path::new("/lib").join(&outcome.note_path);
    annotations.push(annotation(&id, "new", "第一章", 1, 0));

    let disk = fs.read_to_string(&path).unwrap().replace("# 《测试书》读书笔记", "# 《测试书》读书笔记\n\n第一次手写");
    fs.write_atomic_str(&path, &disk).unwrap();
    sync.pull_from_markdown(&outcome.note_path, &mut annotations, &mut base, NOW + 100).unwrap();
    let disk = fs.read_to_string(&path).unwrap().replace("第一次手写", "第二次手写");
    fs.write_atomic_str(&path, &disk).unwrap();
    sync.pull_from_markdown(&outcome.note_path, &mut annotations, &mut base, NOW + 200).unwrap();

    assert!(!annotations[0].deleted);
    assert!(!base.records.contains_key("new"));
}

#[test]
fn deleted_callout_collapses_blank_lines_but_keeps_chapter_by_default() {
    let fs = MemBookFs::new();
    let sync = engine(&fs);
    let id = BookId::new("bk_keep_empty_chapter");
    let first = annotation(&id, "a1", "第一章", 1, 0);
    let second = annotation(&id, "a2", "第二章", 2, 0);
    let mut base = baseline(&id);
    let outcome = sync.push_to_markdown(&book_meta("测试书"), &sidecar(&id, "测试书"), "书架/test.epub", &[first.clone(), second.clone()], &mut base).unwrap();
    let path = Path::new("/lib").join(&outcome.note_path);
    let mut first = first;
    first.deleted = true;
    first.updated_at = NOW + 1;

    sync.push_to_markdown(&book_meta("测试书"), &sidecar(&id, "测试书"), "书架/test.epub", &[first, second], &mut base).unwrap();
    let text = fs.read_to_string(&path).unwrap();
    assert!(text.contains("## 第一章\n\n## 第二章"), "{text}");
    assert!(!text.contains("ann=a1"));
}

#[test]
fn prune_empty_chapters_removes_only_headings_without_callouts_or_handwriting() {
    let fs = MemBookFs::new();
    let sync = NoteSyncEngine::new(
        fs.clone(),
        PathBuf::from("/lib"),
        NoteSyncConfig { prune_empty_chapters: true, ..Default::default() },
    );
    let id = BookId::new("bk_prune_empty_chapter");
    let empty = annotation(&id, "empty", "空章", 1, 0);
    let handwritten = annotation(&id, "written", "有手写内容", 2, 0);
    let remaining = annotation(&id, "remaining", "保留章", 3, 0);
    let mut base = baseline(&id);
    let outcome = sync.push_to_markdown(
        &book_meta("测试书"),
        &sidecar(&id, "测试书"),
        "书架/test.epub",
        &[empty.clone(), handwritten.clone(), remaining.clone()],
        &mut base,
    ).unwrap();
    let path = Path::new("/lib").join(&outcome.note_path);
    let text = fs.read_to_string(&path).unwrap().replace("## 有手写内容\n\n", "## 有手写内容\n\n章节小结：必须保留\n\n");
    fs.write_atomic_str(&path, &text).unwrap();
    let mut empty = empty;
    empty.deleted = true;
    empty.updated_at = NOW + 1;
    let mut handwritten = handwritten;
    handwritten.deleted = true;
    handwritten.updated_at = NOW + 1;

    sync.push_to_markdown(&book_meta("测试书"), &sidecar(&id, "测试书"), "书架/test.epub", &[empty, handwritten, remaining], &mut base).unwrap();
    let text = fs.read_to_string(&path).unwrap();
    assert!(!text.contains("## 空章"), "{text}");
    assert!(text.contains("## 有手写内容\n\n章节小结：必须保留\n\n## 保留章"), "{text}");
    assert!(!text.contains("ann=empty"));
    assert!(!text.contains("ann=written"));
    assert!(text.contains("ann=remaining"));
}

#[test]
fn callout_heading_keeps_only_a_dot_and_legacy_labels_still_parse() {
    let id = BookId::new("bk_heading");
    let ann = annotation(&id, "a1", "第一章", 1, 0);
    let block = NoteSyncEngine::<MemBookFs>::format_annotation_callout(&ann).unwrap();
    assert_eq!(block.lines().next().unwrap(), "> [!quote] ● [回到原文](quiet://book/bk_heading?ann=a1&color=yellow)");
    assert!(!block.contains("黄色摘录"));

    let sync = engine(&MemBookFs::new());
    let legacy = "> [!quote] 绿色摘录 · [回到原文](quiet://book/bk_heading?ann=a1)\n> 摘录 a1\n>\n> **批注**：旧笔记";
    let parsed = sync.parse_markdown_note(legacy).unwrap();
    assert_eq!(parsed.callouts.len(), 1);
    assert_eq!(parsed.callouts[0].link.color, Some(HighlightColor::Green));
    assert_eq!(parsed.callouts[0].note, "旧笔记");

    let fs = MemBookFs::new();
    let sync = engine(&fs);
    let mut base = baseline(&id);
    let outcome = sync.push_to_markdown(&book_meta("测试书"), &sidecar(&id, "测试书"), "书架/test.epub", std::slice::from_ref(&ann), &mut base).unwrap();
    let path = Path::new("/lib").join(&outcome.note_path);
    let old = fs.read_to_string(&path).unwrap().replacen("● [回到原文]", "黄色摘录 · [回到原文]", 1);
    fs.write_atomic_str(&path, &old).unwrap();
    let outcome = sync.push_to_markdown(&book_meta("测试书"), &sidecar(&id, "测试书"), "书架/test.epub", &[ann], &mut base).unwrap();
    assert_eq!(outcome.updated, 1);
    let text = fs.read_to_string(&path).unwrap();
    assert!(text.contains("> [!quote] ● [回到原文](quiet://book/bk_heading?ann=a1&color=yellow)"));
    assert!(!text.contains("黄色摘录"));
}
