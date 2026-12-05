use quiet_reader::anchor::{AnchorMatch, TextAnchor, build_anchor, resolve_anchor};
use quiet_reader::epub::{ChapterCache, EpubReader, LruChapterCache};
use quiet_reader::xhtml::{XhtmlParseOptions, parse_xhtml_to_blocks, parse_xhtml_with_options};
use quiet_reader::{
    BlockKind, BookBlock, BookChapter, BookFs, InlineLink, InlineSpan, MemBookFs, TextAlign, TextMarks,
};
use std::path::Path;
use std::sync::Arc;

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

fn container() -> Vec<u8> {
    r##"<?xml version="1.0"?><container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="OEBPS/package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"##.as_bytes().to_vec()
}

fn base_files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("mimetype", b"application/epub+zip".to_vec()),
        ("META-INF/container.xml", container()),
        ("OEBPS/Images/cover.png", vec![1, 2, 3]),
        ("OEBPS/Images/pic.png", vec![4, 5, 6]),
        ("OEBPS/Styles/style.css", b"p { text-align: justify; }".to_vec()),
    ]
}

fn epub3_files() -> Vec<(&'static str, Vec<u8>)> {
    let mut files = base_files();
    files.extend([
        ("OEBPS/package.opf", r##"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="uid">book-3</dc:identifier><dc:title>第三版</dc:title><dc:creator>甲作者</dc:creator><dc:creator>乙作者</dc:creator><dc:language>zh-CN</dc:language><dc:description>简介三</dc:description><meta property="dcterms:modified">2026-01-01T00:00:00Z</meta></metadata><manifest><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/><item id="c1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="Text/ch2.xhtml" media-type="application/xhtml+xml"/><item id="cover" href="Images/cover.png" media-type="image/png" properties="cover-image"/><item id="pic" href="Images/pic.png" media-type="image/png"/><item id="css" href="Styles/style.css" media-type="text/css"/></manifest><spine><itemref idref="c1"/><itemref idref="c2"/></spine></package>"##.as_bytes().to_vec()),
        ("OEBPS/nav.xhtml", r##"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="toc"><ol><li><a href="Text/ch1.xhtml">第一章</a><ol><li><a href="Text/ch1.xhtml#part">小节</a></li></ol></li><li><a href="Text/ch2.xhtml">第二章</a></li></ol></nav></body></html>"##.as_bytes().to_vec()),
        ("OEBPS/Text/ch1.xhtml", r##"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>第一章</title></head><body><h1 id="part">第一章</h1><p>正文一<img src="../Images/pic.png" alt="图"/></p></body></html>"##.as_bytes().to_vec()),
        ("OEBPS/Text/ch2.xhtml", r##"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>正文二，不应在 open 时进入缓存。</p></body></html>"##.as_bytes().to_vec()),
    ]);
    files
}

fn epub2_files() -> Vec<(&'static str, Vec<u8>)> {
    let mut files = base_files();
    files.extend([
        ("OEBPS/package.opf", r##"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="uid">book-2</dc:identifier><dc:title>第二版</dc:title><dc:creator>旧作者</dc:creator><dc:language>en</dc:language><dc:description>简介二</dc:description><meta name="cover" content="cover"/></metadata><manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/><item id="c1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/><item id="cover" href="Images/cover.png" media-type="image/png"/><item id="css" href="Styles/style.css" media-type="text/css"/></manifest><spine toc="ncx"><itemref idref="c1"/></spine></package>"##.as_bytes().to_vec()),
        ("OEBPS/toc.ncx", r##"<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/"><navMap><navPoint id="n1"><navLabel><text>旧第一章</text></navLabel><content src="Text/ch1.xhtml"/><navPoint id="n2"><navLabel><text>旧小节</text></navLabel><content src="Text/ch1.xhtml#s"/></navPoint></navPoint></navMap></ncx>"##.as_bytes().to_vec()),
        ("OEBPS/Text/ch1.xhtml", r##"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>旧第一章</title></head><body><h1 id="s">旧第一章</h1><p>EPUB 2 正文</p></body></html>"##.as_bytes().to_vec()),
    ]);
    files
}

#[test]
fn opens_epub3_lazily_and_reads_relative_resources() {
    let mut book = quiet_reader::EpubBook::open_bytes(epub_zip(epub3_files())).unwrap();
    assert_eq!(book.meta().title, "第三版");
    assert_eq!(book.meta().authors, ["甲作者", "乙作者"]);
    assert_eq!(book.meta().language.as_deref(), Some("zh-CN"));
    assert_eq!(book.meta().description.as_deref(), Some("简介三"));
    assert_eq!(book.meta().cover_href.as_deref(), Some("OEBPS/Images/cover.png"));
    assert_eq!(book.meta().spine_count, 2);
    assert_eq!(book.spine()[0].href, "OEBPS/Text/ch1.xhtml");
    assert_eq!(book.spine()[1].idref, "c2");
    assert_eq!(book.toc()[0].title, "第一章");
    assert_eq!(book.toc()[0].spine_index, Some(0));
    assert_eq!(book.toc()[0].children[0].fragment.as_deref(), Some("part"));
    assert!(book.cache().is_empty());

    let chapter = book.load_chapter(0).unwrap();
    assert_eq!(chapter.title, "第一章");
    assert_eq!(chapter.spine_index, 0);
    assert_eq!(chapter.blocks[0].kind, BlockKind::Heading(1));
    assert_eq!(book.cache().len(), 1);
    let cached = book.load_chapter(0).unwrap();
    assert!(Arc::ptr_eq(&chapter, &cached));
    assert_eq!(book.read_resource("../Images/pic.png").unwrap(), [4, 5, 6]);
    assert_eq!(book.cover_bytes().unwrap().unwrap(), [1, 2, 3]);
    book.prefetch_adjacent(0).unwrap();
    assert!(book.cache_mut().get(1).is_some());
}

#[test]
fn opens_epub2_ncx_and_book_fs_bytes() {
    let fs = MemBookFs::new();
    fs.write(Path::new("books/old.epub"), &epub_zip(epub2_files())).unwrap();
    let mut book = quiet_reader::EpubBook::open_with_fs(&fs, Path::new("books/old.epub")).unwrap();
    assert_eq!(book.meta().title, "第二版");
    assert_eq!(book.meta().authors, ["旧作者"]);
    assert_eq!(book.toc()[0].title, "旧第一章");
    assert_eq!(book.toc()[0].children[0].fragment.as_deref(), Some("s"));
    assert_eq!(book.toc()[0].children[0].spine_index, Some(0));
    assert!(book.cache().is_empty());
    assert_eq!(book.load_chapter(0).unwrap().blocks[1].plain_text(), "EPUB 2 正文");
    assert_eq!(book.read_resource("Styles/style.css").unwrap(), b"p { text-align: justify; }");
    assert!(book.load_chapter(1).is_err());
}

#[test]
fn converts_blocks_inline_styles_tables_images_and_footnotes() {
    let xhtml = r##"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><head><title>示例章</title><style>.center { text-align: center; text-indent: 2em; } .fancy { font-weight: 700; font-style: italic; text-decoration: underline line-through; }</style></head><body>
      <h1>标题</h1><div class="center">直接<strong>文本</strong><p style="text-align: right">普通 <b>粗</b> <i>斜</i> <u>下</u> <del>删</del> <code>x</code> H<sup>2</sup>O<sub>2</sub> <span class="fancy">花</span></p></div>
      <blockquote><p>引用内容</p></blockquote><ol start="3"><li>第一项<ul><li>嵌套项</li></ul></li><li value="7">第二项</li></ol>
      <pre><code class="language-rust">fn main() {
    println!("好");
}</code></pre>
      <table><tr><th colspan="2" style="text-align:center">表头</th></tr><tr><td>甲</td><td>乙</td></tr></table>
      <figure><img src="../Images/a.png" alt="替代"/><figcaption>图片说明</figcaption></figure><hr/><svg><image href="../Images/vector.png"/></svg>
      <p>脚注<a epub:type="noteref" href="#fn1">1</a> <a href="ch2.xhtml#s">内链</a> <a href="https://example.com">外链</a></p>
      <aside epub:type="footnote" id="fn1"><p>脚注正文</p></aside>
    </body></html>"##;
    let chapter = parse_xhtml_with_options(xhtml, "OEBPS/Text/ch1.xhtml", &XhtmlParseOptions { spine_index: 4, fallback_title: Some("备用".into()) }).unwrap();
    assert_eq!(chapter.spine_index, 4);
    assert_eq!(chapter.title, "示例章");
    assert!(chapter.blocks.iter().enumerate().all(|(i, b)| b.index == i));
    assert_eq!(chapter.blocks[0].dom_path, "body/h1[0]");
    let direct = chapter.blocks.iter().find(|b| b.plain_text() == "直接文本").unwrap();
    assert_eq!(direct.align, TextAlign::Center);
    assert_eq!(direct.text_indent_em, 2.0);
    assert!(direct.spans[1].marks.bold);
    let styled = chapter.blocks.iter().find(|b| b.plain_text().contains("普通")).unwrap();
    assert_eq!(styled.align, TextAlign::End);
    assert!(styled.spans.iter().any(|s| s.text == "粗" && s.marks.bold));
    assert!(styled.spans.iter().any(|s| s.text == "斜" && s.marks.italic));
    assert!(styled.spans.iter().any(|s| s.text == "下" && s.marks.underline));
    assert!(styled.spans.iter().any(|s| s.text == "删" && s.marks.strike));
    assert!(styled.spans.iter().any(|s| s.text == "x" && s.marks.code));
    assert!(styled.spans.iter().any(|s| s.text == "2" && s.marks.sup));
    assert!(styled.spans.iter().any(|s| s.text == "2" && s.marks.sub));
    assert!(styled.spans.iter().any(|s| s.text == "花" && s.marks.bold && s.marks.italic && s.marks.underline && s.marks.strike));
    assert!(chapter.blocks.iter().any(|b| b.kind == BlockKind::Blockquote && b.plain_text() == "引用内容"));
    assert!(chapter.blocks.iter().any(|b| b.kind == BlockKind::ListItem { ordered: true, depth: 0, number: Some(3) }));
    assert!(chapter.blocks.iter().any(|b| b.kind == BlockKind::ListItem { ordered: false, depth: 1, number: None }));
    assert!(chapter.blocks.iter().any(|b| b.kind == BlockKind::ListItem { ordered: true, depth: 0, number: Some(7) }));
    let code = chapter.blocks.iter().find(|b| matches!(b.kind, BlockKind::CodeBlock { .. })).unwrap();
    assert_eq!(code.kind, BlockKind::CodeBlock { lang: Some("rust".into()) });
    assert_eq!(code.plain_text(), "fn main() {\n    println!(\"好\");\n}");
    let table = chapter.blocks.iter().find_map(|b| match &b.kind { BlockKind::Table(t) => Some(t), _ => None }).unwrap();
    assert_eq!(table.headers[0].cells[0].colspan, 2);
    assert_eq!(table.rows[0].cells[1].spans[0].text, "乙");
    let image = chapter.blocks.iter().find(|b| matches!(b.kind, BlockKind::Image { caption: Some(_), .. })).unwrap();
    assert_eq!(image.kind, BlockKind::Image { href: "OEBPS/Images/a.png".into(), alt: "替代".into(), caption: Some("图片说明".into()) });
    assert!(chapter.blocks.iter().any(|b| b.kind == BlockKind::Image { href: "OEBPS/Images/vector.png".into(), alt: String::new(), caption: None }));
    assert!(chapter.blocks.iter().any(|b| b.kind == BlockKind::Divider));
    let links = chapter.blocks.iter().flat_map(|b| &b.spans).filter_map(|s| s.marks.link.as_ref()).collect::<Vec<_>>();
    assert!(links.contains(&&InlineLink::Footnote("fn1".into())));
    assert!(links.contains(&&InlineLink::Internal { href: "OEBPS/Text/ch2.xhtml".into(), fragment: Some("s".into()) }));
    assert!(links.contains(&&InlineLink::External("https://example.com".into())));
    assert_eq!(chapter.footnotes["fn1"][0].plain_text(), "脚注正文");
    assert!(!chapter.blocks.iter().any(|b| b.plain_text() == "脚注正文"));
}

#[test]
fn collapses_whitespace_but_preserves_pre_and_common_footnotes() {
    let chapter = parse_xhtml_to_blocks(r##"<html><body><div>  中文
 <em> 留白 </em>  测试 </div><pre>  a
 b  </pre><p>注<a href="#fn2">[2]</a></p><div id="fn2"><p>常见脚注</p></div><p><b>粗 </b> <i>斜</i></p><p style="font-weight:700; font-style:italic; text-decoration:underline">全段样式</p></body></html>"##, "ch.xhtml").unwrap();
    assert_eq!(chapter.blocks[0].plain_text(), "中文 留白 测试");
    assert_eq!(chapter.blocks[1].plain_text(), "  a\n b  ");
    assert_eq!(chapter.footnotes["fn2"][0].plain_text(), "常见脚注");
    assert!(chapter.blocks[2].spans.iter().any(|s| s.marks.link == Some(InlineLink::Footnote("fn2".into()))));
    assert_eq!(chapter.blocks[3].plain_text(), "粗 斜");
    assert!(chapter.blocks[4].spans.iter().all(|s| s.marks.bold && s.marks.italic && s.marks.underline));
}

#[test]
fn epub3_type_attributes_work_with_nonstandard_footnote_ids() {
    let chapter = parse_xhtml_to_blocks(r##"<html xmlns:epub="http://www.idpf.org/2007/ops"><body><p>注<a epub:type="noteref" href="#ref-alpha">1</a></p><aside epub:type="footnote" id="ref-alpha"><p>独立脚注</p></aside></body></html>"##, "ch.xhtml").unwrap();
    assert_eq!(chapter.footnotes["ref-alpha"][0].plain_text(), "独立脚注");
    assert!(chapter.blocks[0].spans.iter().any(|span| span.marks.link == Some(InlineLink::Footnote("ref-alpha".into()))));
}

#[test]
fn css_comments_at_rules_and_nested_style_text_are_handled() {
    let chapter = parse_xhtml_to_blocks(r##"<html><head><style>
        /* leading comment */.center { text-align: center; }
        @media screen { p { text-indent: 1.5em; } .inside { text-align: justify; } }
        @page { margin: 1em; }
        @font-face { font-family: Example; }
        .after { text-align: right; }
    </style></head><body><p class="center">居中</p><p class="inside">媒体</p><p class="after">后续</p><pre>甲<style>.ignored { text-align: center; }</style>乙<script>bad()</script></pre></body></html>"##, "ch.xhtml").unwrap();
    assert_eq!(chapter.blocks[0].align, TextAlign::Center);
    assert_eq!(chapter.blocks[0].text_indent_em, 1.5);
    assert_eq!(chapter.blocks[1].align, TextAlign::Justify);
    assert_eq!(chapter.blocks[2].align, TextAlign::End);
    assert_eq!(chapter.blocks[3].plain_text(), "甲乙");
}

fn chapter(blocks: &[&str]) -> BookChapter {
    BookChapter {
        href: "OEBPS/ch.xhtml".into(),
        blocks: blocks.iter().enumerate().map(|(index, text)| BookBlock {
            index,
            dom_path: format!("body/p[{index}]"),
            kind: BlockKind::Paragraph,
            spans: vec![InlineSpan { text: (*text).into(), marks: TextMarks::default() }],
            align: TextAlign::Start,
            text_indent_em: 0.0,
            children: Vec::new(),
        }).collect(),
        ..Default::default()
    }
}

#[test]
fn builds_and_resolves_exact_unicode_cross_block_anchor() {
    let ch = chapter(&["中文边界🙂结束", "第二段全角，标点"]);
    let start = ch.blocks[0].plain_text().find("边界").unwrap();
    let end = ch.blocks[1].plain_text().find("，").unwrap() + "，".len();
    let anchor = build_anchor(&ch, 0, start, 1, end).unwrap();
    assert_eq!(anchor.exact_quote, "边界🙂结束\n第二段全角，");
    assert_eq!(anchor.prefix_ctx, "中文");
    assert_eq!(anchor.suffix_ctx, "标点");
    let resolved = resolve_anchor(&ch, &anchor).unwrap();
    assert_eq!(resolved.confidence, AnchorMatch::Exact);
    assert_eq!((resolved.start_block, resolved.start_utf8), (0, start));
    assert_eq!((resolved.end_block, resolved.end_utf8), (1, end));
}

#[test]
fn fuzzy_relocates_shifted_cross_block_and_disambiguates_with_context() {
    let original = chapter(&["忽略", "前甲目标后", "下一"]);
    let text = original.blocks[1].plain_text();
    let start = text.find("目标").unwrap();
    let anchor = build_anchor(&original, 1, start, 1, start + "目标".len()).unwrap();
    let moved = chapter(&["新增块", "忽略", "前甲目标后", "前乙目标后", "下一"]);
    let resolved = resolve_anchor(&moved, &anchor).unwrap();
    assert_eq!(resolved.confidence, AnchorMatch::Fuzzy);
    assert_eq!((resolved.start_block, resolved.start_utf8, resolved.end_block), (2, start, 2));

    let cross = TextAnchor { start_block: 99, start_utf8: 1, end_block: 100, end_utf8: 1, ..build_anchor(&original, 1, 0, 2, original.blocks[2].plain_text().len()).unwrap() };
    let moved_cross = chapter(&["新增块", "忽略", "前甲目标后", "下一"]);
    let cross_resolved = resolve_anchor(&moved_cross, &cross).unwrap();
    assert_eq!(cross_resolved.confidence, AnchorMatch::Fuzzy);
    assert_eq!((cross_resolved.start_block, cross_resolved.start_utf8), (2, 0));
    assert_eq!((cross_resolved.end_block, cross_resolved.end_utf8), (3, "下一".len()));
}

#[test]
fn strong_context_beats_unrelated_nearby_duplicate_after_three_block_shift() {
    let original = chapter(&["开头", "前缀关键词后缀"]);
    let text = original.blocks[1].plain_text();
    let start = text.find("关键词").unwrap();
    let anchor = build_anchor(&original, 1, start, 1, start + "关键词".len()).unwrap();
    let moved = chapter(&["无关关键词", "新增一", "新增二", "新增三", "前缀关键词后缀"]);
    let resolved = resolve_anchor(&moved, &anchor).unwrap();
    assert_eq!(resolved.confidence, AnchorMatch::Fuzzy);
    assert_eq!((resolved.start_block, resolved.start_utf8, resolved.end_block), (4, start, 4));
}

#[test]
fn invalid_utf8_offsets_never_slice_inside_characters() {
    let ch = chapter(&["甲🙂乙目标丙"]);
    let text = ch.blocks[0].plain_text();
    let start = text.find("目标").unwrap();
    let anchor = TextAnchor { start_utf8: 1, end_utf8: 2, ..build_anchor(&ch, 0, start, 0, start + "目标".len()).unwrap() };
    let resolved = resolve_anchor(&ch, &anchor).unwrap();
    assert_eq!(resolved.start_utf8, start);
    assert!(text.is_char_boundary(resolved.start_utf8));
    assert!(text.is_char_boundary(resolved.end_utf8));
}

#[test]
fn lru_cache_supports_update_remove_clear_and_default_capacity() {
    let mut cache = LruChapterCache::default();
    assert_eq!(cache.capacity(), 5);
    let chapter = |i| Arc::new(BookChapter { spine_index: i, ..Default::default() });
    cache.put(0, chapter(0));
    cache.put(1, chapter(1));
    cache.put(0, chapter(10));
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.get(0).unwrap().spine_index, 10);
    assert!(cache.remove(1).is_some());
    assert!(cache.remove(1).is_none());
    cache.clear();
    assert!(cache.is_empty());
}
