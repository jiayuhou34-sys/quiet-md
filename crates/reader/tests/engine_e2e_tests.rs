use quiet_reader::anchor::build_anchor;
use quiet_reader::{
    BookFs, HighlightColor, MemBookFs, NoteSyncConfig, ReaderCommand, ReaderEngine, ReaderError,
    ReaderEvent, ReaderStore, TextAnchor, TypographyConfig, ViewMode,
};
use std::path::{Path, PathBuf};

const LIB_ROOT: &str = "/lib";

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (0_u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

fn push_u16(out: &mut Vec<u8>, value: u16) { out.extend_from_slice(&value.to_le_bytes()); }
fn push_u32(out: &mut Vec<u8>, value: u32) { out.extend_from_slice(&value.to_le_bytes()); }

fn epub_zip(files: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
    let entries = files.len() as u16;
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, bytes) in files {
        let offset = out.len() as u32;
        let crc = crc32(&bytes);
        push_u32(&mut out, 0x0403_4b50);
        push_u16(&mut out, 20);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u32(&mut out, crc);
        push_u32(&mut out, bytes.len() as u32);
        push_u32(&mut out, bytes.len() as u32);
        push_u16(&mut out, name.len() as u16);
        push_u16(&mut out, 0);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&bytes);

        push_u32(&mut central, 0x0201_4b50);
        push_u16(&mut central, 20);
        push_u16(&mut central, 20);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u32(&mut central, crc);
        push_u32(&mut central, bytes.len() as u32);
        push_u32(&mut central, bytes.len() as u32);
        push_u16(&mut central, name.len() as u16);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u32(&mut central, 0);
        push_u32(&mut central, offset);
        central.extend_from_slice(name.as_bytes());
    }
    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    push_u32(&mut out, 0x0605_4b50);
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u16(&mut out, entries);
    push_u16(&mut out, entries);
    push_u32(&mut out, central_size);
    push_u32(&mut out, central_offset);
    push_u16(&mut out, 0);
    out
}

fn sample_epub3_bytes() -> Vec<u8> {
    let container = r##"<?xml version="1.0"?><container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="OEBPS/package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"##;
    let opf = r##"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
        <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
            <dc:identifier id="uid">quiet-sample-001</dc:identifier>
            <dc:title>置身事内</dc:title>
            <dc:creator>兰小欢</dc:creator>
            <dc:language>zh-CN</dc:language>
            <dc:description>中国政府与经济发展导论</dc:description>
            <meta property="dcterms:modified">2026-01-01T00:00:00Z</meta>
        </metadata>
        <manifest>
            <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
            <item id="ch1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>
            <item id="ch2" href="Text/ch2.xhtml" media-type="application/xhtml+xml"/>
            <item id="ch3" href="Text/ch3.xhtml" media-type="application/xhtml+xml"/>
            <item id="cover" href="Images/cover.png" media-type="image/png" properties="cover-image"/>
            <item id="fig1" href="Images/fig1.png" media-type="image/png"/>
        </manifest>
        <spine>
            <itemref idref="ch1"/>
            <itemref idref="ch2"/>
            <itemref idref="ch3"/>
        </spine>
    </package>"##;
    let nav = r##"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="toc"><ol>
        <li><a href="Text/ch1.xhtml">第一章 地方政府的权力与事务</a><ol><li><a href="Text/ch1.xhtml#sec1">第一节 事权划分</a></li></ol></li>
        <li><a href="Text/ch2.xhtml">第二章 财税与政府行为</a></li>
        <li><a href="Text/ch3.xhtml">第三章 政府投融资与债务</a></li>
    </ol></nav></body></html>"##;
    let ch1 = r##"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>第一章</title></head><body>
        <h1 id="sec1">第一章 地方政府的权力与事务</h1>
        <p>事权划分的三大理论包括公共服务的规模经济、信息复杂性与激励相容。</p>
        <p>理解政府行为需要从条块关系和行政边界出发。</p>
    </body></html>"##;
    let ch2 = r##"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>第二章</title></head><body>
        <h1>第二章 财税与政府行为</h1>
        <p>分税制改革重塑了中央与地方的财政分配格局，土地财政随之兴起。</p>
        <p>招商引资推动了地方工业化进程与基础设施建设。</p>
    </body></html>"##;
    let ch3 = r##"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>第三章</title></head><body>
        <h1>第三章 政府投融资与债务</h1>
        <p>城投公司通过土地抵押和银行贷款为城市化筹集长期资金。</p>
    </body></html>"##;
    epub_zip(vec![
        ("mimetype", b"application/epub+zip".to_vec()),
        ("META-INF/container.xml", container.as_bytes().to_vec()),
        ("OEBPS/package.opf", opf.as_bytes().to_vec()),
        ("OEBPS/nav.xhtml", nav.as_bytes().to_vec()),
        ("OEBPS/Text/ch1.xhtml", ch1.as_bytes().to_vec()),
        ("OEBPS/Text/ch2.xhtml", ch2.as_bytes().to_vec()),
        ("OEBPS/Text/ch3.xhtml", ch3.as_bytes().to_vec()),
        ("OEBPS/Images/cover.png", vec![0x89, 0x50, 0x4E, 0x47, 0x01]),
        ("OEBPS/Images/fig1.png", vec![0x89, 0x50, 0x4E, 0x47, 0x02]),
    ])
}

fn new_engine(fs: &MemBookFs, device: &str) -> ReaderEngine<MemBookFs> {
    ReaderEngine::new(fs.clone(), PathBuf::from(LIB_ROOT), device, NoteSyncConfig::default())
}

fn anchor_for_phrase(engine: &ReaderEngine<MemBookFs>, block_index: usize, phrase: &str) -> TextAnchor {
    let chapter = engine.snapshot().current_chapter.as_ref().expect("chapter loaded");
    let text = chapter.blocks[block_index].plain_text();
    let start = text.find(phrase).unwrap_or_else(|| panic!("phrase {phrase:?} not found in {text:?}"));
    build_anchor(chapter, block_index, start, block_index, start + phrase.len()).unwrap()
}

#[test]
fn e2e_open_book_persists_view_mode_typography_and_progress_across_reopen() {
    let fs = MemBookFs::new();
    let epub_bytes = sample_epub3_bytes();
    let rel_path = PathBuf::from("书架/置身事内.epub");
    fs.write(&Path::new(LIB_ROOT).join(&rel_path), &epub_bytes).unwrap();

    let mut engine = new_engine(&fs, "mac-1");
    let open_events = engine.dispatch(ReaderCommand::OpenBook { path: rel_path.clone() }).unwrap();
    assert!(matches!(open_events.first(), Some(ReaderEvent::BookOpened { .. })));
    assert!(matches!(open_events.get(1), Some(ReaderEvent::ChapterLoaded { spine: 0, .. })));
    assert!(matches!(open_events.get(2), Some(ReaderEvent::AnnotationsChanged { spine: 0, list }) if list.is_empty()));

    assert_eq!(engine.snapshot().meta.as_ref().unwrap().title, "置身事内");
    assert_eq!(engine.snapshot().book_path.as_deref(), Some(rel_path.as_path()));
    assert_eq!(engine.snapshot().current_spine, 0);
    assert_eq!(engine.cover_bytes().unwrap().as_deref(), Some(&[0x89, 0x50, 0x4E, 0x47, 0x01][..]));
    assert_eq!(engine.read_resource("../Images/fig1.png").unwrap(), vec![0x89, 0x50, 0x4E, 0x47, 0x02]);

    let custom_typo = TypographyConfig {
        font_family: "Songti SC".into(),
        font_size: 20.0,
        line_height: 1.9,
        content_width: 680.0,
        paragraph_spacing: 16.0,
        text_indent: 2.0,
        theme_id: "sepia".into(),
    };
    engine.dispatch(ReaderCommand::SetViewMode(ViewMode::Paged)).unwrap();
    engine.dispatch(ReaderCommand::SetTypography(custom_typo.clone())).unwrap();

    let nav_events = engine.dispatch(ReaderCommand::GoToSpine(1)).unwrap();
    assert!(matches!(nav_events[0], ReaderEvent::ChapterLoaded { spine: 1, .. }));
    assert!(matches!(nav_events[1], ReaderEvent::PositionChanged { ref progress } if progress.spine_index == 1));
    assert!(matches!(nav_events[2], ReaderEvent::AnnotationsChanged { spine: 1, .. }));
    assert!(matches!(engine.dispatch(ReaderCommand::GoToSpine(9)), Err(ReaderError::SpineOutOfBounds { index: 9, count: 3 })));

    let saved_book_id = engine.snapshot().book_id.clone().unwrap();
    let saved_progress = engine.snapshot().progress.clone().unwrap();

    // Reopen using an absolute library path in a brand new engine instance.
    let mut reopened = new_engine(&fs, "mac-1");
    let reopen_events = reopened
        .dispatch(ReaderCommand::OpenBook { path: Path::new(LIB_ROOT).join(&rel_path) })
        .unwrap();
    assert!(matches!(reopen_events[0], ReaderEvent::BookOpened { ref book_id, .. } if *book_id == saved_book_id));
    assert!(matches!(reopen_events[1], ReaderEvent::ChapterLoaded { spine: 1, .. }));
    assert_eq!(reopened.snapshot().book_path.as_deref(), Some(rel_path.as_path()));
    assert_eq!(reopened.snapshot().view_mode, ViewMode::Paged);
    assert_eq!(reopened.snapshot().typography, custom_typo);
    assert_eq!(reopened.snapshot().current_spine, 1);
    assert_eq!(reopened.snapshot().progress.as_ref().unwrap().spine_index, saved_progress.spine_index);
    assert_eq!(reopened.snapshot().current_chapter.as_ref().unwrap().spine_index, 1);
    assert_eq!(fs.read(&Path::new(LIB_ROOT).join(&rel_path)).unwrap(), epub_bytes);
}

#[test]
fn e2e_create_highlights_across_chapters_generates_ordered_markdown_callouts() {
    let fs = MemBookFs::new();
    let rel_path = PathBuf::from("书架/置身事内.epub");
    fs.write(&Path::new(LIB_ROOT).join(&rel_path), &sample_epub3_bytes()).unwrap();

    let mut engine = new_engine(&fs, "mac-1");
    engine.dispatch(ReaderCommand::OpenBook { path: rel_path }).unwrap();

    // Create a highlight in chapter 2 first, then two highlights in chapter 1 (reverse order).
    engine.dispatch(ReaderCommand::GoToSpine(1)).unwrap();
    let a_ch2 = anchor_for_phrase(&engine, 1, "分税制改革");
    let ev_ch2 = engine.dispatch(ReaderCommand::CreateHighlight {
        anchor: a_ch2,
        color: HighlightColor::Blue,
        note: "央地财政重构起点".into(),
    }).unwrap();
    assert!(matches!(ev_ch2[0], ReaderEvent::AnnotationsChanged { spine: 1, ref list } if list.len() == 1));
    assert!(matches!(ev_ch2[1], ReaderEvent::NoteSynced { added: 1, .. }));

    engine.dispatch(ReaderCommand::GoToSpine(0)).unwrap();
    let a_ch1_late = anchor_for_phrase(&engine, 2, "条块关系");
    engine.dispatch(ReaderCommand::CreateHighlight {
        anchor: a_ch1_late,
        color: HighlightColor::Green,
        note: "行政体系结构".into(),
    }).unwrap();

    let a_ch1_early = anchor_for_phrase(&engine, 1, "三大理论");
    engine.dispatch(ReaderCommand::CreateHighlight {
        anchor: a_ch1_early,
        color: HighlightColor::Yellow,
        note: "规模经济与激励相容".into(),
    }).unwrap();

    let expected_note_rel = PathBuf::from("读书笔记/置身事内/置身事内 · 读书笔记.md");
    assert_eq!(engine.current_note_rel_path(), Some(expected_note_rel.clone()));
    assert_eq!(engine.snapshot().annotations.len(), 3);
    assert_eq!(engine.snapshot().annotations[0].quote, "三大理论");
    assert_eq!(engine.snapshot().annotations[1].quote, "条块关系");
    assert_eq!(engine.snapshot().annotations[2].quote, "分税制改革");
    assert!(engine.snapshot().annotations.iter().all(|a| a.id.len() == 8));

    let note_text = fs.read_to_string(&Path::new(LIB_ROOT).join(&expected_note_rel)).unwrap();
    let book_id = engine.snapshot().book_id.as_ref().unwrap().as_str();
    assert!(note_text.contains(&format!("book_id: \"{book_id}\"")));
    assert!(note_text.contains("## 第一章 地方政府的权力与事务"));
    assert!(note_text.contains("## 第二章 财税与政府行为"));
    assert!(note_text.contains("> [!quote] ● [回到原文](quiet://book/"));
    assert!(note_text.contains("&color=yellow)"));
    assert!(note_text.contains("&color=green)"));
    assert!(note_text.contains("&color=blue)"));
    assert!(!note_text.contains("摘录 · [回到原文]"));
    assert!(note_text.contains("> **批注**：规模经济与激励相容"));
    assert!(note_text.contains("> **批注**：行政体系结构"));
    assert!(note_text.contains("> **批注**：央地财政重构起点"));

    // Verify chapter order and within-chapter annotation order in generated Markdown.
    let pos_h1 = note_text.find("## 第一章 地方政府的权力与事务").unwrap();
    let pos_h2 = note_text.find("## 第二章 财税与政府行为").unwrap();
    let pos_early = note_text.find("三大理论").unwrap();
    let pos_late = note_text.find("条块关系").unwrap();
    let pos_ch2 = note_text.find("分税制改革").unwrap();
    assert!(pos_h1 < pos_early && pos_early < pos_late && pos_late < pos_h2 && pos_h2 < pos_ch2);
}

#[test]
fn e2e_bidirectional_markdown_sync_preserves_handwritten_prose_and_pulls_edits_and_deletions() {
    let fs = MemBookFs::new();
    let rel_path = PathBuf::from("书架/置身事内.epub");
    fs.write(&Path::new(LIB_ROOT).join(&rel_path), &sample_epub3_bytes()).unwrap();

    let mut engine = new_engine(&fs, "mac-1");
    engine.dispatch(ReaderCommand::OpenBook { path: rel_path }).unwrap();

    let a1 = anchor_for_phrase(&engine, 1, "三大理论");
    engine.dispatch(ReaderCommand::CreateHighlight {
        anchor: a1,
        color: HighlightColor::Yellow,
        note: "初始批注一".into(),
    }).unwrap();
    let a2 = anchor_for_phrase(&engine, 2, "条块关系");
    engine.dispatch(ReaderCommand::CreateHighlight {
        anchor: a2,
        color: HighlightColor::Pink,
        note: "初始批注二".into(),
    }).unwrap();
    engine.dispatch(ReaderCommand::GoToSpine(1)).unwrap();
    let a3 = anchor_for_phrase(&engine, 1, "土地财政");
    engine.dispatch(ReaderCommand::CreateHighlight {
        anchor: a3,
        color: HighlightColor::Green,
        note: "初始批注三".into(),
    }).unwrap();

    let id1 = engine.snapshot().annotations[0].id.clone();
    let id2 = engine.snapshot().annotations[1].id.clone();
    let id3 = engine.snapshot().annotations[2].id.clone();

    let note_rel = engine.current_note_rel_path().unwrap();
    let note_abs = Path::new(LIB_ROOT).join(&note_rel);
    let mut md = fs.read_to_string(&note_abs).unwrap();

    // (a) Add handwritten full-book review and chapter reflections.
    let overview = "全书总评：这是一本剖析中国地方经济运作的佳作，值得反复阅读。\n\n";
    let ch1_reflection = "\n章节感悟：权力边界与信息成本决定了上下级分工。\n";
    md = md.replacen("## 第一章 地方政府的权力与事务", &format!("{overview}## 第一章 地方政府的权力与事务"), 1);
    md = md.replacen("## 第二章 财税与政府行为", &format!("{ch1_reflection}\n## 第二章 财税与政府行为"), 1);

    // (b) Edit callout 1's note and color in Markdown.
    let parsed = engine.note_sync().parse_markdown_note(&md).unwrap();
    let c1 = parsed.callouts.iter().find(|c| c.link.ann_id == id1).unwrap();
    let c1_edited = md[c1.byte_range.0..c1.byte_range.1]
        .replace("color=yellow", "color=purple")
        .replace("**批注**：初始批注一", "**批注**：Markdown 端润色后的批注一");
    md.replace_range(c1.byte_range.0..c1.byte_range.1, &c1_edited);

    // (c) Delete callout 2 from Markdown.
    let parsed = engine.note_sync().parse_markdown_note(&md).unwrap();
    let c2 = parsed.callouts.iter().find(|c| c.link.ann_id == id2).unwrap();
    md.replace_range(c2.byte_range.0..c2.byte_range.1, "");
    fs.write_atomic_str(&note_abs, &md).unwrap();

    // Pull external changes into the reader engine.
    let pull_events = engine.dispatch(ReaderCommand::PullNotesFromDisk).unwrap();
    assert!(pull_events.iter().any(|e| matches!(e, ReaderEvent::AnnotationsChanged { .. })));
    assert!(!pull_events.iter().any(|e| matches!(e, ReaderEvent::ConflictDetected { .. })));

    assert_eq!(engine.snapshot().annotations.len(), 2);
    let pulled_1 = engine.snapshot().annotations.iter().find(|a| a.id == id1).unwrap();
    assert_eq!(pulled_1.note, "Markdown 端润色后的批注一");
    assert_eq!(pulled_1.color, HighlightColor::Purple);
    assert!(!engine.snapshot().annotations.iter().any(|a| a.id == id2));

    // Reader updates callout 3 (color only -> note_updated_at stays unchanged) and creates a new highlight in chapter 2.
    let before_note_ts = engine.snapshot().annotations.iter().find(|a| a.id == id3).unwrap().note_updated_at;
    engine.dispatch(ReaderCommand::UpdateAnnotation {
        id: id3.clone(),
        note: None,
        color: Some(HighlightColor::Blue),
    }).unwrap();
    let updated_3 = engine.snapshot().annotations.iter().find(|a| a.id == id3).unwrap();
    assert_eq!(updated_3.color, HighlightColor::Blue);
    assert_eq!(updated_3.note_updated_at, before_note_ts);

    let a4 = anchor_for_phrase(&engine, 2, "招商引资");
    engine.dispatch(ReaderCommand::CreateHighlight {
        anchor: a4,
        color: HighlightColor::Yellow,
        note: "新增第二章批注".into(),
    }).unwrap();

    // Handwritten review and chapter reflection must remain 100% intact, and the new highlight must land under chapter 2.
    let final_md = fs.read_to_string(&note_abs).unwrap();
    assert!(final_md.contains(overview));
    assert!(final_md.contains(ch1_reflection));
    assert!(final_md.contains("**批注**：Markdown 端润色后的批注一"));
    assert!(final_md.contains("color=purple"));
    assert!(!final_md.contains(&format!("ann={id2}")));
    assert!(final_md.contains(&format!("ann={id3}&color=blue")));
    assert!(final_md.contains("**批注**：新增第二章批注"));

    let pos_ch2_heading = final_md.find("## 第二章 财税与政府行为").unwrap();
    let pos_new_note = final_md.find("新增第二章批注").unwrap();
    assert!(pos_new_note > pos_ch2_heading);
}

#[test]
fn e2e_concurrent_edit_conflict_preserves_both_sides_and_second_pull_is_idempotent() {
    let fs = MemBookFs::new();
    let rel_path = PathBuf::from("书架/置身事内.epub");
    fs.write(&Path::new(LIB_ROOT).join(&rel_path), &sample_epub3_bytes()).unwrap();

    let mut engine = new_engine(&fs, "mac-1");
    engine.dispatch(ReaderCommand::OpenBook { path: rel_path }).unwrap();
    let anchor = anchor_for_phrase(&engine, 1, "三大理论");
    engine.dispatch(ReaderCommand::CreateHighlight {
        anchor,
        color: HighlightColor::Yellow,
        note: "初始版本".into(),
    }).unwrap();

    let ann = engine.snapshot().annotations[0].clone();
    let note_abs = Path::new(LIB_ROOT).join(engine.current_note_rel_path().unwrap());

    // Side 1: external Markdown editor modifies annotation A on disk.
    let disk_edited = fs.read_to_string(&note_abs).unwrap().replace("初始版本", "外部 Markdown 端修改");
    fs.write_atomic_str(&note_abs, &disk_edited).unwrap();

    // Side 2: reader sidecar receives a concurrent edit to annotation A (e.g. synced from another device before pull).
    let remote_store = ReaderStore::new(fs.clone(), PathBuf::from(LIB_ROOT), "ipad-2");
    let mut reader_edited = ann.clone();
    reader_edited.note = "阅读器端并发修改".into();
    reader_edited.note_updated_at += 50;
    reader_edited.updated_at += 50;
    remote_store.upsert_annotation(reader_edited).unwrap();

    // Pull detects conflict, preserves both texts, and writes merged backup back to Markdown.
    let events = engine.dispatch(ReaderCommand::PullNotesFromDisk).unwrap();
    assert!(events.iter().any(|e| matches!(e, ReaderEvent::AnnotationsChanged { .. })));
    assert!(events.iter().any(|e| matches!(e, ReaderEvent::ConflictDetected { ann_id, .. } if *ann_id == ann.id)));
    assert!(events.iter().any(|e| matches!(e, ReaderEvent::NoteSynced { .. })));

    let merged_note = engine.snapshot().annotations[0].note.clone();
    assert!(merged_note.contains("外部 Markdown 端修改"));
    assert!(merged_note.contains("[另一端修改备份]"));
    assert!(merged_note.contains("阅读器端并发修改"));

    let md_after_conflict = fs.read_to_string(&note_abs).unwrap();
    assert!(md_after_conflict.contains("外部 Markdown 端修改"));
    assert!(md_after_conflict.contains("[另一端修改备份]"));
    assert!(md_after_conflict.contains("阅读器端并发修改"));

    // Second pull must be completely idempotent: no events, no rewritten note, no duplicate backup.
    let note_mtime_before = fs.modified_ms(&note_abs).unwrap();
    let second_events = engine.dispatch(ReaderCommand::PullNotesFromDisk).unwrap();
    assert!(second_events.is_empty());
    assert_eq!(engine.snapshot().annotations[0].note, merged_note);
    assert_eq!(fs.read_to_string(&note_abs).unwrap(), md_after_conflict);
    assert_eq!(fs.modified_ms(&note_abs).unwrap(), note_mtime_before);
}

#[test]
fn e2e_go_to_annotation_cross_chapter_and_recover_all_state_after_epub_rename() {
    let fs = MemBookFs::new();
    let old_rel = PathBuf::from("书架/置身事内.epub");
    let epub_bytes = sample_epub3_bytes();
    fs.write(&Path::new(LIB_ROOT).join(&old_rel), &epub_bytes).unwrap();

    let mut engine = new_engine(&fs, "mac-1");
    engine.dispatch(ReaderCommand::OpenBook { path: old_rel.clone() }).unwrap();
    let original_book_id = engine.snapshot().book_id.clone().unwrap();

    // Create annotations in chapter 1 and chapter 3.
    let a1 = anchor_for_phrase(&engine, 1, "规模经济");
    engine.dispatch(ReaderCommand::CreateHighlight {
        anchor: a1,
        color: HighlightColor::Yellow,
        note: "第一章摘录".into(),
    }).unwrap();

    engine.dispatch(ReaderCommand::GoToSpine(2)).unwrap();
    let a3 = anchor_for_phrase(&engine, 1, "城投公司");
    engine.dispatch(ReaderCommand::CreateHighlight {
        anchor: a3,
        color: HighlightColor::Blue,
        note: "第三章摘录".into(),
    }).unwrap();

    let ann_ch1_id = engine.snapshot().annotations.iter().find(|a| a.spine_order == 0).unwrap().id.clone();
    let ann_ch3_id = engine.snapshot().annotations.iter().find(|a| a.spine_order == 2).unwrap().id.clone();
    let note_rel = engine.current_note_rel_path().unwrap();

    // Currently on chapter 3 -> jump back to chapter 1 via GoToAnnotation.
    let jump_events = engine.dispatch(ReaderCommand::GoToAnnotation(ann_ch1_id.clone())).unwrap();
    assert!(matches!(jump_events[0], ReaderEvent::ChapterLoaded { spine: 0, .. }));
    assert!(matches!(jump_events[1], ReaderEvent::PositionChanged { ref progress } if progress.spine_index == 0 && progress.anchor.exact_quote == "规模经济"));
    assert_eq!(engine.snapshot().current_spine, 0);

    // Jump forward to chapter 3 via GoToAnnotation.
    let jump_ch3 = engine.dispatch(ReaderCommand::GoToAnnotation(ann_ch3_id.clone())).unwrap();
    assert!(matches!(jump_ch3[0], ReaderEvent::ChapterLoaded { spine: 2, .. }));
    assert_eq!(engine.snapshot().current_spine, 2);

    // Unknown annotation ID and invalid anchor href return typed errors.
    assert!(matches!(engine.dispatch(ReaderCommand::GoToAnnotation("missing1".into())), Err(ReaderError::AnnotationNotFound(_))));
    assert!(matches!(
        engine.dispatch(ReaderCommand::GoToAnchor(TextAnchor { spine_href: "OEBPS/Text/nope.xhtml".into(), ..Default::default() })),
        Err(ReaderError::InvalidAnchor(_))
    ));

    // Rename/move the EPUB file inside the library without touching sidecar or notes.
    let new_rel = PathBuf::from("归档/经济/置身事内-精装版.epub");
    fs.write(&Path::new(LIB_ROOT).join(&new_rel), &epub_bytes).unwrap();
    fs.remove_file(&Path::new(LIB_ROOT).join(&old_rel)).unwrap();

    // Open renamed EPUB in a fresh engine -> recover book_id, all annotations, note_path, and progress.
    let mut reopened = new_engine(&fs, "mac-1");
    reopened.dispatch(ReaderCommand::OpenBook { path: new_rel.clone() }).unwrap();
    assert_eq!(reopened.snapshot().book_id.as_ref(), Some(&original_book_id));
    assert_eq!(reopened.snapshot().book_path.as_deref(), Some(new_rel.as_path()));
    assert_eq!(reopened.snapshot().current_spine, 2);
    assert_eq!(reopened.snapshot().annotations.len(), 2);
    assert!(reopened.snapshot().annotations.iter().any(|a| a.id == ann_ch1_id && a.note == "第一章摘录"));
    assert!(reopened.snapshot().annotations.iter().any(|a| a.id == ann_ch3_id && a.note == "第三章摘录"));
    assert_eq!(reopened.current_note_rel_path(), Some(note_rel.clone()));

    // SyncNotesNow updates frontmatter book_path to the renamed EPUB without losing annotations.
    let sync_events = reopened.dispatch(ReaderCommand::SyncNotesNow).unwrap();
    assert!(sync_events.iter().any(|e| matches!(e, ReaderEvent::NoteSynced { .. })));
    let synced_md = fs.read_to_string(&Path::new(LIB_ROOT).join(&note_rel)).unwrap();
    assert!(synced_md.contains("归档/经济/置身事内-精装版.epub"));
    assert!(synced_md.contains("第一章摘录"));
    assert!(synced_md.contains("第三章摘录"));
}

#[test]
fn e2e_soft_delete_and_restore_annotation_roundtrip() {
    let fs = MemBookFs::new();
    let rel_path = PathBuf::from("书架/置身事内.epub");
    fs.write(&Path::new(LIB_ROOT).join(&rel_path), &sample_epub3_bytes()).unwrap();

    let mut engine = new_engine(&fs, "mac-1");
    engine.dispatch(ReaderCommand::OpenBook { path: rel_path }).unwrap();

    let anchor = anchor_for_phrase(&engine, 1, "信息复杂性");
    engine.dispatch(ReaderCommand::CreateHighlight {
        anchor,
        color: HighlightColor::Green,
        note: "可恢复的重要批注".into(),
    }).unwrap();
    let ann_id = engine.snapshot().annotations[0].id.clone();
    let note_abs = Path::new(LIB_ROOT).join(engine.current_note_rel_path().unwrap());
    assert!(fs.read_to_string(&note_abs).unwrap().contains(&format!("ann={ann_id}")));

    // Soft-delete removes annotation from snapshot and callout from Markdown.
    let del_events = engine.dispatch(ReaderCommand::DeleteAnnotation { id: ann_id.clone() }).unwrap();
    assert!(matches!(del_events[0], ReaderEvent::AnnotationsChanged { spine: 0, ref list } if list.is_empty()));
    assert!(matches!(del_events[1], ReaderEvent::NoteSynced { removed: 1, .. }));
    assert!(engine.snapshot().annotations.is_empty());
    assert!(!fs.read_to_string(&note_abs).unwrap().contains(&format!("ann={ann_id}")));
    assert!(matches!(engine.dispatch(ReaderCommand::GoToAnnotation(ann_id.clone())), Err(ReaderError::AnnotationNotFound(_))));

    // Restore brings annotation back to snapshot and re-inserts callout into Markdown.
    let restore_events = engine.dispatch(ReaderCommand::RestoreAnnotation { id: ann_id.clone() }).unwrap();
    assert!(matches!(restore_events[0], ReaderEvent::AnnotationsChanged { spine: 0, ref list } if list.len() == 1));
    assert!(matches!(restore_events[1], ReaderEvent::NoteSynced { added: 1, .. }));
    assert_eq!(engine.snapshot().annotations.len(), 1);
    assert_eq!(engine.snapshot().annotations[0].id, ann_id);
    assert_eq!(engine.snapshot().annotations[0].note, "可恢复的重要批注");
    assert_eq!(engine.snapshot().annotations[0].color, HighlightColor::Green);

    let restored_md = fs.read_to_string(&note_abs).unwrap();
    assert!(restored_md.contains(&format!("ann={ann_id}&color=green")));
    assert!(restored_md.contains("**批注**：可恢复的重要批注"));

    // Deleting/restoring unknown IDs returns AnnotationNotFound.
    assert!(matches!(engine.dispatch(ReaderCommand::DeleteAnnotation { id: "deadbeef".into() }), Err(ReaderError::AnnotationNotFound(_))));
    assert!(matches!(engine.dispatch(ReaderCommand::RestoreAnnotation { id: "deadbeef".into() }), Err(ReaderError::AnnotationNotFound(_))));
}

#[test]
fn e2e_open_book_auto_pulls_external_note_edits_and_go_to_anchor_heals_shifted_offsets() {
    let fs = MemBookFs::new();
    let rel_path = PathBuf::from("书架/置身事内.epub");
    fs.write(&Path::new(LIB_ROOT).join(&rel_path), &sample_epub3_bytes()).unwrap();

    let mut engine = new_engine(&fs, "mac-1");
    engine.dispatch(ReaderCommand::OpenBook { path: rel_path.clone() }).unwrap();
    let anchor = anchor_for_phrase(&engine, 1, "三大理论");
    engine.dispatch(ReaderCommand::CreateHighlight {
        anchor: anchor.clone(),
        color: HighlightColor::Yellow,
        note: "原批注".into(),
    }).unwrap();
    let note_abs = Path::new(LIB_ROOT).join(engine.current_note_rel_path().unwrap());

    // Edit the Markdown note while the book is closed.
    let edited = fs.read_to_string(&note_abs).unwrap().replace("**批注**：原批注", "**批注**：关闭期间在外部修改");
    fs.write_atomic_str(&note_abs, &edited).unwrap();

    // Reopening the book automatically pulls the external edit into snapshot and AnnotationsChanged.
    let mut reopened = new_engine(&fs, "mac-1");
    let open_events = reopened.dispatch(ReaderCommand::OpenBook { path: rel_path }).unwrap();
    assert!(matches!(
        open_events.get(2),
        Some(ReaderEvent::AnnotationsChanged { spine: 0, list })
            if list.len() == 1 && list[0].note == "关闭期间在外部修改"
    ));
    assert_eq!(reopened.snapshot().annotations[0].note, "关闭期间在外部修改");

    // GoToAnchor heals shifted block/utf8 offsets using exact_quote + context and switches chapters.
    let shifted = TextAnchor {
        spine_href: "OEBPS/Text/ch2.xhtml".into(),
        start_block: 0,
        start_utf8: 0,
        end_block: 0,
        end_utf8: 0,
        exact_quote: "土地财政".into(),
        ..Default::default()
    };
    let anchor_events = reopened.dispatch(ReaderCommand::GoToAnchor(shifted)).unwrap();
    assert!(matches!(anchor_events[0], ReaderEvent::ChapterLoaded { spine: 1, .. }));
    let pos = anchor_events.iter().find_map(|e| match e {
        ReaderEvent::PositionChanged { progress } => Some(progress),
        _ => None,
    }).unwrap();
    assert_eq!(pos.spine_index, 1);
    assert_eq!(pos.anchor.start_block, 1);
    assert!(pos.anchor.start_utf8 > 0);
    assert_eq!(pos.anchor.exact_quote, "土地财政");
}

#[test]
fn e2e_a_stylesheet_linked_from_the_archive_styles_a_chapter_title() {
    use quiet_reader::{BlockKind, EpubBook, EpubReader};

    let container = r##"<?xml version="1.0"?><container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="OEBPS/package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"##;
    let opf = r##"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
        <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="uid">quiet-css-001</dc:identifier><dc:title>样式书</dc:title></metadata>
        <manifest>
            <item id="ch1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>
            <item id="css" href="Styles/style.css" media-type="text/css"/>
        </manifest>
        <spine><itemref idref="ch1"/></spine>
    </package>"##;
    let ch1 = r##"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>第一章</title><link href="../Styles/style.css" rel="stylesheet" type="text/css"/></head><body>
        <p class="calibre_7"><span class="calibre4"><span class="bold">Chapter_1</span></span></p>
        <p class="calibre_9">正文第一段。</p>
    </body></html>"##;
    let css = ".calibre4 { font-size: 1.125em } .bold { font-weight: bold } .calibre_9 { text-indent: 2em }";
    let bytes = epub_zip(vec![
        ("mimetype", b"application/epub+zip".to_vec()),
        ("META-INF/container.xml", container.as_bytes().to_vec()),
        ("OEBPS/package.opf", opf.as_bytes().to_vec()),
        ("OEBPS/Text/ch1.xhtml", ch1.as_bytes().to_vec()),
        ("OEBPS/Styles/style.css", css.as_bytes().to_vec()),
    ]);

    let mut book = EpubBook::open_bytes(bytes).unwrap();
    let chapter = book.load_chapter(0).unwrap();
    assert_eq!(chapter.blocks[0].kind, BlockKind::Heading(4));
    assert!(chapter.blocks[0].spans.iter().all(|span| span.marks.bold));
    assert_eq!(chapter.blocks[1].kind, BlockKind::Paragraph);
    assert_eq!(chapter.blocks[1].text_indent_em, 2.0);
}
