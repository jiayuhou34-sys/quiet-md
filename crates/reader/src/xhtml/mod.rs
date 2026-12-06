//! XHTML-to-`BookChapter` conversion using `html5ever`'s forgiving HTML5 tree
//! builder. Only the small CSS subset represented by the reader model is retained.

use crate::api::Result;
use crate::model::{
    BlockKind, BookBlock, BookChapter, InlineLink, InlineSpan, TableBlock, TableCell, TableRow,
    TextAlign, TextMarks,
};
use html5ever::parse_document;
use html5ever::tendril::TendrilSink;
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

/// Optional context supplied when parsing an EPUB spine XHTML document.
/// The longest a block can be and still read as a title rather than a paragraph.
const HEADING_TEXT_MAX_CHARS: usize = 60;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct XhtmlParseOptions {
    pub spine_index: usize,
    pub fallback_title: Option<String>,
    /// The CSS of the stylesheets the document links to, in the order it links them. A book's
    /// headings and body are mostly styled from there rather than from an inline `<style>`.
    pub stylesheets: Vec<String>,
}

/// Parse an EPUB spine XHTML document into a structured [`BookChapter`].
pub fn parse_xhtml_to_blocks(xhtml: &str, spine_href: &str) -> Result<BookChapter> {
    parse_xhtml_with_options(xhtml, spine_href, &XhtmlParseOptions::default())
}

/// Parse an EPUB spine XHTML document with explicit spine index / title hints.
pub fn parse_xhtml_with_options(xhtml: &str, spine_href: &str, opts: &XhtmlParseOptions) -> Result<BookChapter> {
    let dom = parse_document(RcDom::default(), Default::default()).one(xhtml);
    let body = find_element(&dom.document, "body").unwrap_or_else(|| dom.document.clone());
    let mut parser = Parser {
        spine_href,
        rules: Vec::new(),
        footnote_roots: HashSet::new(),
        blocks: Vec::new(),
        parents: HashMap::new(),
    };
    collect_parents(&dom.document, &mut parser.parents);
    // what the document links to first, then its own `<style>`: specificity settles a
    // conflict between them, file order a tie
    for css in &opts.stylesheets { parse_css_rules(&strip_css_comments(css), &mut parser.rules); }
    collect_styles(&dom.document, &mut parser.rules);
    parser.rules.sort_by_key(|rule| specificity(&rule.selector));
    let mut footnotes = Vec::new();
    collect_footnotes(&body, &mut footnotes);
    parser.footnote_roots = footnotes.iter().map(|(_, node)| node_key(node)).collect();
    parser.walk_children(&body, "body", false);
    let mut footnote_map = BTreeMap::new();
    for (id, node) in footnotes {
        let body_blocks = std::mem::take(&mut parser.blocks);
        let path = format!("body/{}[0]", tag_name(&node).unwrap_or("aside"));
        parser.walk_children(&node, &path, false);
        footnote_map.insert(id, std::mem::replace(&mut parser.blocks, body_blocks));
    }
    let title = find_element(&dom.document, "title")
        .map(|n| collapse_space(&raw_text(&n)))
        .filter(|s| !s.is_empty())
        .or_else(|| parser.blocks.iter().find_map(|b| match b.kind {
            BlockKind::Heading(_) if !b.plain_text().is_empty() => Some(b.plain_text()),
            _ => None,
        }))
        .or_else(|| opts.fallback_title.clone())
        .unwrap_or_default();
    Ok(BookChapter {
        spine_index: opts.spine_index,
        href: spine_href.to_string(),
        title,
        blocks: parser.blocks,
        footnotes: footnote_map,
    })
}

#[derive(Default, Clone)]
struct Style {
    align: Option<TextAlign>,
    indent: Option<f32>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strike: Option<bool>,
    /// `font-size` as a multiple of the body size.
    size: Option<f32>,
}

impl Style {
    fn apply(&mut self, other: &Style) {
        if other.align.is_some() { self.align = other.align; }
        if other.indent.is_some() { self.indent = other.indent; }
        if other.bold.is_some() { self.bold = other.bold; }
        if other.italic.is_some() { self.italic = other.italic; }
        if other.underline.is_some() { self.underline = other.underline; }
        if other.strike.is_some() { self.strike = other.strike; }
        if other.size.is_some() { self.size = other.size; }
    }
}

fn styled_marks(mut marks: TextMarks, style: &Style) -> TextMarks {
    marks.bold |= style.bold.unwrap_or(false);
    marks.italic |= style.italic.unwrap_or(false);
    marks.underline |= style.underline.unwrap_or(false);
    marks.strike |= style.strike.unwrap_or(false);
    marks
}

struct CssRule {
    selector: String,
    style: Style,
}

struct Parser<'a> {
    spine_href: &'a str,
    rules: Vec<CssRule>,
    footnote_roots: HashSet<usize>,
    blocks: Vec<BookBlock>,
    parents: HashMap<usize, Handle>,
}

impl Parser<'_> {
    fn walk_children(&mut self, node: &Handle, path: &str, quote: bool) {
        let mut inline = Vec::new();
        let marks = styled_marks(TextMarks::default(), &self.style(node));
        let mut counters = HashMap::<String, usize>::new();
        for child in node.children.borrow().iter() {
            if self.footnote_roots.contains(&node_key(child)) { continue; }
            match &child.data {
                NodeData::Text { .. } => collect_inline(child, marks.clone(), false, self, &mut inline),
                NodeData::Element { .. } if is_inline(child) => {
                    collect_inline(child, marks.clone(), false, self, &mut inline);
                }
                NodeData::Element { name, .. } if name.local.as_ref() == "br" => {
                    append_text(&mut inline, "\n", marks.clone(), false);
                }
                NodeData::Element { name, .. } => {
                    flush_inline(&mut inline, self, node, path, quote);
                    let tag = name.local.as_ref();
                    let index = counters.entry(tag.to_string()).or_default();
                    let child_path = format!("{path}/{tag}[{}]", *index);
                    *index += 1;
                    self.walk_block(child, &child_path, quote);
                }
                _ => {}
            }
        }
        flush_inline(&mut inline, self, node, path, quote);
    }

    fn walk_block(&mut self, node: &Handle, path: &str, quote: bool) {
        let Some(tag) = tag_name(node) else { return; };
        if self.footnote_roots.contains(&node_key(node)) || matches!(tag, "script" | "style" | "head" | "template") {
            return;
        }
        if matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
            let level = tag[1..].parse().unwrap_or(1);
            self.text_block(node, path, if quote { BlockKind::Blockquote } else { BlockKind::Heading(level) });
        } else if tag == "p" {
            self.text_block(node, path, if quote { BlockKind::Blockquote } else { BlockKind::Paragraph });
        } else if tag == "blockquote" {
            self.walk_children(node, path, true);
        } else if matches!(tag, "ul" | "ol") {
            self.list(node, path, 0, quote);
        } else if tag == "pre" {
            self.code_block(node, path);
        } else if tag == "table" {
            self.table(node, path);
        } else if tag == "figure" {
            self.figure(node, path);
        } else if tag == "img" {
            self.image(node, path, None);
        } else if tag == "svg" {
            if let Some(image) = find_element(node, "image") {
                self.image(&image, &format!("{path}/image[0]"), None);
            }
        } else if tag == "hr" {
            self.push(BookBlock {
                index: 0,
                dom_path: path.to_string(),
                kind: BlockKind::Divider,
                align: TextAlign::Start,
                text_indent_em: 0.0,
                spans: Vec::new(),
                children: Vec::new(),
            });
        } else if tag == "li" {
            self.list_item(node, path, false, 0, None, quote);
        } else {
            self.walk_children(node, path, quote);
        }
    }

    fn text_block(&mut self, node: &Handle, path: &str, kind: BlockKind) {
        let mut spans = Vec::new();
        let marks = styled_marks(TextMarks::default(), &self.style(node));
        collect_inline_children(node, marks, false, self, &mut spans);
        trim_spans(&mut spans);
        if !spans.is_empty() {
            let style = self.style(node);
            let kind = match kind {
                BlockKind::Paragraph => self.heading_for(node, &spans).unwrap_or(BlockKind::Paragraph),
                other => other,
            };
            self.push(BookBlock {
                index: 0,
                dom_path: path.to_string(),
                kind,
                align: style.align.unwrap_or_default(),
                text_indent_em: style.indent.unwrap_or(0.0),
                spans,
                children: Vec::new(),
            });
        }
        self.nested_images(node, path);
    }

    /// The largest `font-size` the block's own text is set in, as a multiple of the body size:
    /// its own, and that of the spans it wraps. An emphasis tag the book enlarges
    /// (`b { font-size: 1.1em }`) says nothing about a title.
    fn text_scale(&self, node: &Handle) -> f32 {
        fn walk(parser: &Parser<'_>, node: &Handle, scale: &mut f32) {
            for child in node.children.borrow().iter() {
                if !matches!(tag_name(child), Some("span" | "font")) { continue; }
                if let Some(size) = parser.style(child).size { *scale = scale.max(size); }
                walk(parser, child, scale);
            }
        }
        let mut scale = self.style(node).size.unwrap_or(1.0);
        walk(self, node, &mut scale);
        scale
    }

    /// What a paragraph set larger than the body reads as. Calibre and most hand-made EPUBs
    /// style a chapter title as a `<p>` instead of an `<h1>`, and drawn as body text it cannot
    /// be told from the text under it. A long block stays a paragraph however large it is set.
    fn heading_for(&self, node: &Handle, spans: &[InlineSpan]) -> Option<BlockKind> {
        if spans.iter().map(|span| span.text.trim().chars().count()).sum::<usize>() > HEADING_TEXT_MAX_CHARS { return None; }
        let scale = self.text_scale(node);
        let all_bold = spans.iter().all(|span| span.marks.bold);
        let level = if scale >= 1.6 { 2 } else if scale >= 1.4 { 3 } else if scale >= 1.2 || (scale > 1.0 && all_bold) { 4 } else { return None };
        Some(BlockKind::Heading(level))
    }

    fn code_block(&mut self, node: &Handle, path: &str) {
        let text = raw_text(node);
        let lang = find_element(node, "code").and_then(|n| attribute(&n, "class"))
            .or_else(|| attribute(node, "class"))
            .and_then(|classes| classes.split_whitespace().find_map(|class| {
                class.strip_prefix("language-").or_else(|| class.strip_prefix("lang-")).map(str::to_string)
            }));
        self.push(BookBlock {
            index: 0,
            dom_path: path.to_string(),
            kind: BlockKind::CodeBlock { lang },
            align: TextAlign::Start,
            text_indent_em: 0.0,
            spans: if text.is_empty() { Vec::new() } else { vec![InlineSpan { text, marks: TextMarks { code: true, ..Default::default() } }] },
            children: Vec::new(),
        });
    }

    fn list(&mut self, node: &Handle, path: &str, depth: u8, quote: bool) {
        let ordered = tag_name(node) == Some("ol");
        let mut next = attribute(node, "start").and_then(|s| s.trim().parse::<u32>().ok()).unwrap_or(1);
        let mut li_index = 0;
        let mut counters = HashMap::<String, usize>::new();
        for child in node.children.borrow().iter() {
            let Some(tag) = tag_name(child) else { continue; };
            if tag == "li" {
                let number = if ordered {
                    let value = attribute(child, "value").and_then(|s| s.trim().parse::<u32>().ok()).unwrap_or(next);
                    next = value.saturating_add(1);
                    Some(value)
                } else { None };
                let child_path = format!("{path}/li[{li_index}]");
                li_index += 1;
                self.list_item(child, &child_path, ordered, depth, number, quote);
            } else {
                let index = counters.entry(tag.to_string()).or_default();
                let child_path = format!("{path}/{tag}[{}]", *index);
                *index += 1;
                self.walk_block(child, &child_path, quote);
            }
        }
    }

    fn list_item(&mut self, node: &Handle, path: &str, ordered: bool, depth: u8, number: Option<u32>, quote: bool) {
        let mut spans = Vec::new();
        collect_list_inline(node, self, &mut spans);
        trim_spans(&mut spans);
        if !spans.is_empty() {
            let style = self.style(node);
            self.push(BookBlock {
                index: 0,
                dom_path: path.to_string(),
                kind: if quote { BlockKind::Blockquote } else { BlockKind::ListItem { ordered, depth, number } },
                align: style.align.unwrap_or_default(),
                text_indent_em: style.indent.unwrap_or(0.0),
                spans,
                children: Vec::new(),
            });
        }
        let mut list_index = 0;
        for child in node.children.borrow().iter() {
            if matches!(tag_name(child), Some("ul" | "ol")) {
                let tag = tag_name(child).unwrap();
                self.list(child, &format!("{path}/{tag}[{list_index}]"), depth.saturating_add(1), quote);
                list_index += 1;
            }
        }
        self.nested_images(node, path);
    }

    fn table(&mut self, node: &Handle, path: &str) {
        let mut table = TableBlock::default();
        let mut rows = Vec::new();
        collect_elements(node, "tr", &mut rows);
        for row in rows {
            let mut cells = Vec::new();
            let mut header_row = false;
            for cell in row.children.borrow().iter().filter(|n| matches!(tag_name(n), Some("th" | "td"))) {
                let header = tag_name(cell) == Some("th");
                header_row |= header;
                let mut spans = Vec::new();
                collect_inline_children(cell, TextMarks::default(), false, self, &mut spans);
                trim_spans(&mut spans);
                let style = self.style(cell);
                cells.push(TableCell {
                    spans,
                    header,
                    colspan: span_attribute(cell, "colspan"),
                    rowspan: span_attribute(cell, "rowspan"),
                    align: style.align.unwrap_or_default(),
                });
            }
            if header_row { table.headers.push(TableRow { cells }); } else { table.rows.push(TableRow { cells }); }
        }
        self.push(BookBlock {
            index: 0,
            dom_path: path.to_string(),
            kind: BlockKind::Table(table),
            align: self.style(node).align.unwrap_or_default(),
            text_indent_em: 0.0,
            spans: Vec::new(),
            children: Vec::new(),
        });
    }

    fn figure(&mut self, node: &Handle, path: &str) {
        let image = find_element(node, "img").or_else(|| find_element(node, "image"));
        let caption = find_element(node, "figcaption").map(|n| collapse_space(&raw_text(&n))).filter(|s| !s.is_empty());
        if let Some(image) = image {
            self.image(&image, path, caption);
        } else if let Some(caption) = caption {
            self.push(BookBlock {
                index: 0,
                dom_path: path.to_string(),
                kind: BlockKind::Paragraph,
                align: self.style(node).align.unwrap_or_default(),
                text_indent_em: self.style(node).indent.unwrap_or(0.0),
                spans: vec![InlineSpan { text: caption, marks: TextMarks::default() }],
                children: Vec::new(),
            });
        }
    }

    fn image(&mut self, node: &Handle, path: &str, caption: Option<String>) {
        let Some(src) = attribute(node, "src").or_else(|| attribute(node, "href")).or_else(|| attribute(node, "xlink:href")) else { return; };
        self.push(BookBlock {
            index: 0,
            dom_path: path.to_string(),
            kind: BlockKind::Image {
                href: resolve_href(self.spine_href, &src),
                alt: attribute(node, "alt").or_else(|| attribute(node, "aria-label")).unwrap_or_default(),
                caption,
            },
            align: self.style(node).align.unwrap_or_default(),
            text_indent_em: 0.0,
            spans: Vec::new(),
            children: Vec::new(),
        });
    }

    fn nested_images(&mut self, node: &Handle, path: &str) {
        let mut counters = HashMap::<String, usize>::new();
        for child in node.children.borrow().iter() {
            let Some(tag) = tag_name(child) else { continue; };
            let index = counters.entry(tag.to_string()).or_default();
            let child_path = format!("{path}/{tag}[{}]", *index);
            *index += 1;
            if matches!(tag, "img" | "image") {
                self.image(child, &child_path, None);
            } else if tag != "pre" {
                self.nested_images(child, &child_path);
            }
        }
    }

    fn style(&self, node: &Handle) -> Style {
        let mut style = Style::default();
        for rule in &self.rules {
            if selector_matches(&rule.selector, node, &self.parents) { style.apply(&rule.style); }
        }
        if let Some(inline) = attribute(node, "style") { style.apply(&parse_style(&inline)); }
        style
    }

    fn push(&mut self, mut block: BookBlock) {
        block.index = self.blocks.len();
        self.blocks.push(block);
    }
}

fn flush_inline(spans: &mut Vec<InlineSpan>, parser: &mut Parser<'_>, node: &Handle, path: &str, quote: bool) {
    trim_spans(spans);
    if spans.is_empty() { return; }
    let style = parser.style(node);
    let kind = if quote { BlockKind::Blockquote } else { parser.heading_for(node, spans).unwrap_or(BlockKind::Paragraph) };
    parser.push(BookBlock {
        index: 0,
        dom_path: path.to_string(),
        kind,
        align: style.align.unwrap_or_default(),
        text_indent_em: style.indent.unwrap_or(0.0),
        spans: std::mem::take(spans),
        children: Vec::new(),
    });
}

fn is_inline(node: &Handle) -> bool {
    matches!(tag_name(node), Some(
        "a" | "abbr" | "b" | "bdi" | "bdo" | "code" | "del" | "em" | "font" | "i" |
        "kbd" | "mark" | "q" | "rp" | "rt" | "ruby" | "s" | "samp" | "small" |
        "span" | "strike" | "strong" | "sub" | "sup" | "time" | "u" | "var" | "wbr"
    ))
}

fn collect_inline_children(node: &Handle, marks: TextMarks, preserve: bool, parser: &Parser<'_>, out: &mut Vec<InlineSpan>) {
    for child in node.children.borrow().iter() {
        collect_inline(child, marks.clone(), preserve, parser, out);
    }
}

fn collect_inline(node: &Handle, mut marks: TextMarks, preserve: bool, parser: &Parser<'_>, out: &mut Vec<InlineSpan>) {
    match &node.data {
        NodeData::Text { contents } => append_text(out, &contents.borrow(), marks, preserve),
        NodeData::Element { name, .. } => {
            let tag = name.local.as_ref();
            if matches!(tag, "script" | "style" | "img" | "image" | "svg" | "template") { return; }
            if tag == "br" {
                append_text(out, "\n", marks, preserve);
                return;
            }
            marks.bold |= matches!(tag, "b" | "strong");
            marks.italic |= matches!(tag, "i" | "em");
            marks.underline |= tag == "u";
            marks.strike |= matches!(tag, "s" | "strike" | "del");
            marks.code |= tag == "code";
            marks.sup |= tag == "sup";
            marks.sub |= tag == "sub";
            let style = parser.style(node);
            marks.bold |= style.bold.unwrap_or(false);
            marks.italic |= style.italic.unwrap_or(false);
            marks.underline |= style.underline.unwrap_or(false);
            marks.strike |= style.strike.unwrap_or(false);
            if tag == "a" {
                let href = attribute(node, "href").unwrap_or_default();
                let epub_type = attribute(node, "epub:type").unwrap_or_default();
                marks.link = Some(classify_link(parser.spine_href, &href, &epub_type));
            }
            collect_inline_children(node, marks, preserve || tag == "pre", parser, out);
        }
        _ => collect_inline_children(node, marks, preserve, parser, out),
    }
}

fn collect_list_inline(node: &Handle, parser: &Parser<'_>, out: &mut Vec<InlineSpan>) {
    for child in node.children.borrow().iter() {
        if matches!(tag_name(child), Some("ul" | "ol")) { continue; }
        collect_inline(child, TextMarks::default(), false, parser, out);
    }
}

fn append_text(out: &mut Vec<InlineSpan>, text: &str, marks: TextMarks, preserve: bool) {
    let needs_separator = out.last().and_then(|span| span.text.chars().last()).is_some_and(|ch| !ch.is_whitespace());
    let value = if preserve {
        text.to_string()
    } else {
        let mut collapsed = String::new();
        let mut whitespace = false;
        for ch in text.chars() {
            if ch.is_whitespace() {
                whitespace = true;
            } else {
                if whitespace && !collapsed.is_empty() { collapsed.push(' '); }
                if whitespace && collapsed.is_empty() && needs_separator {
                    collapsed.push(' ');
                }
                collapsed.push(ch);
                whitespace = false;
            }
        }
        if whitespace && !collapsed.is_empty() { collapsed.push(' '); }
        if whitespace && collapsed.is_empty() && needs_separator { collapsed.push(' '); }
        collapsed
    };
    if value.is_empty() { return; }
    if let Some(last) = out.last_mut().filter(|last| last.marks == marks) {
        last.text.push_str(&value);
    } else {
        out.push(InlineSpan { text: value, marks });
    }
}

fn trim_spans(spans: &mut Vec<InlineSpan>) {
    while spans.first().is_some_and(|s| s.text.trim().is_empty()) { spans.remove(0); }
    while spans.last().is_some_and(|s| s.text.trim().is_empty()) { spans.pop(); }
    if let Some(first) = spans.first_mut() {
        let trimmed = first.text.trim_start().to_string();
        first.text = trimmed;
    }
    if let Some(last) = spans.last_mut() {
        let trimmed = last.text.trim_end().to_string();
        last.text = trimmed;
    }
    spans.retain(|s| !s.text.is_empty());
}

fn classify_link(spine_href: &str, href: &str, epub_type: &str) -> InlineLink {
    let (path, fragment) = href.split_once('#').map_or((href, None), |(p, f)| (p, Some(f.to_string())));
    let is_note_ref = epub_type.split_whitespace().any(|v| v == "noteref");
    let common_note = fragment.as_deref().is_some_and(|f| {
        let id = f.to_ascii_lowercase();
        id.starts_with("fn") || id.starts_with("footnote") || id.starts_with("note")
    });
    if is_note_ref || (path.is_empty() && common_note) {
        InlineLink::Footnote(fragment.unwrap_or_default())
    } else if href.contains("://") || ["mailto:", "tel:", "data:", "urn:", "ftp:"].iter().any(|p| href.starts_with(p)) {
        InlineLink::External(href.to_string())
    } else {
        InlineLink::Internal {
            href: if path.is_empty() { spine_href.to_string() } else { resolve_href(spine_href, path) },
            fragment,
        }
    }
}

fn resolve_href(spine_href: &str, href: &str) -> String {
    let path = href.split('#').next().unwrap_or(href).split('?').next().unwrap_or(href);
    if path.is_empty() { return spine_href.to_string(); }
    let mut parts = Vec::new();
    if !path.starts_with('/')
        && let Some(parent) = spine_href.rsplit_once('/')
    {
        parts.extend(parent.0.split('/'));
    }
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => { parts.pop(); }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn parse_style(css: &str) -> Style {
    let mut style = Style::default();
    for declaration in css.split(';') {
        let Some((property, value)) = declaration.split_once(':') else { continue; };
        let value = value.trim().to_ascii_lowercase();
        match property.trim().to_ascii_lowercase().as_str() {
            "text-align" => {
                style.align = match value.as_str() {
                    "center" => Some(TextAlign::Center),
                    "right" | "end" => Some(TextAlign::End),
                    "justify" => Some(TextAlign::Justify),
                    "left" | "start" => Some(TextAlign::Start),
                    _ => None,
                };
            }
            "text-indent" => {
                style.indent = value.strip_suffix("em").and_then(|v| v.trim().parse::<f32>().ok())
                    .or_else(|| value.strip_suffix("px").and_then(|v| v.trim().parse::<f32>().ok()).map(|v| v / 16.0));
            }
            "font-size" => {
                style.size = value.strip_suffix("em").and_then(|v| v.trim().parse::<f32>().ok())
                    .or_else(|| value.strip_suffix('%').and_then(|v| v.trim().parse::<f32>().ok()).map(|v| v / 100.0))
                    .filter(|size| (0.1..=10.0).contains(size));
            }
            "font-weight" => {
                style.bold = Some(value == "bold" || value == "bolder" || value.parse::<u32>().is_ok_and(|v| v >= 600));
            }
            "font-style" => style.italic = Some(matches!(value.as_str(), "italic" | "oblique")),
            "text-decoration" | "text-decoration-line" => {
                if value.contains("underline") { style.underline = Some(true); }
                if value.contains("line-through") { style.strike = Some(true); }
            }
            _ => {}
        }
    }
    style
}

fn collect_styles(node: &Handle, rules: &mut Vec<CssRule>) {
    if tag_name(node) == Some("style") {
        parse_css_rules(&strip_css_comments(&style_text(node)), rules);
    }
    for child in node.children.borrow().iter() { collect_styles(child, rules); }
}

fn style_text(node: &Handle) -> String {
    let mut out = String::new();
    for child in node.children.borrow().iter() {
        if let NodeData::Text { contents } = &child.data { out.push_str(&contents.borrow()); }
    }
    out
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start + 2..].find("*/") else { return out; };
        rest = &rest[start + 2 + end + 2..];
    }
    out.push_str(rest);
    out
}

fn parse_css_rules(css: &str, rules: &mut Vec<CssRule>) {
    let mut rest = css;
    while let Some(open) = rest.find('{') {
        if let Some(semi) = rest.find(';') && semi < open {
            rest = &rest[semi + 1..];
            continue;
        }
        let Some(close) = matching_css_brace(rest, open) else { break; };
        let selector = rest[..open].trim();
        let body = &rest[open + 1..close];
        if selector.starts_with('@') {
            if selector.get(..6).is_some_and(|name| name.eq_ignore_ascii_case("@media")) {
                parse_css_rules(body, rules);
            }
        } else {
            for selector in selector.split(',').map(str::trim).filter(|selector| !selector.is_empty()) {
                rules.push(CssRule { selector: selector.to_string(), style: parse_style(body) });
            }
        }
        rest = &rest[close + 1..];
    }
}

fn matching_css_brace(css: &str, open: usize) -> Option<usize> {
    let mut depth = 0_usize;
    for (offset, ch) in css[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 { return Some(open + offset); }
            }
            _ => {}
        }
    }
    None
}

/// Whether `selector` names `node`. A descendant selector holds only for the element it names:
/// `.juzhong1 p` styles the paragraphs inside that box, not every paragraph in the book.
fn selector_matches(selector: &str, node: &Handle, parents: &HashMap<usize, Handle>) -> bool {
    let mut chain: Vec<(&str, bool)> = Vec::new();
    let mut direct = false;
    for token in selector.split_whitespace() {
        if token == ">" { direct = true; continue; }
        chain.push((token, direct));
        direct = false;
    }
    // a compound's flag says how it reaches the one before it, so the subject's own flag
    // governs the first step up and has to outlive the pop
    let Some((compound, mut direct)) = chain.pop() else { return false };
    if !compound_matches(compound, node) { return false; }
    let mut current = node.clone();
    for (compound, above) in chain.into_iter().rev() {
        loop {
            let Some(parent) = parents.get(&node_key(&current)).cloned() else { return false };
            if compound_matches(compound, &parent) { current = parent; break; }
            if direct { return false; }
            current = parent;
        }
        direct = above;
    }
    true
}

/// Whether one compound selector (a tag, classes, an id) names `node`.
fn compound_matches(compound: &str, node: &Handle) -> bool {
    let (compound, id) = compound.split_once('#').map_or((compound, None), |(s, id)| (s, Some(id)));
    if let Some(id) = id {
        return attribute(node, "id").as_deref() == Some(id) && (compound.is_empty() || tag_name(node) == Some(compound));
    }
    let (tag, classes) = compound.split_once('.').map_or((compound, ""), |(tag, classes)| (tag, classes));
    if !tag.is_empty() && tag != "*" && tag_name(node) != Some(tag) { return false; }
    let actual = attribute(node, "class").unwrap_or_default();
    classes.split('.').filter(|c| !c.is_empty()).all(|class| actual.split_whitespace().any(|c| c == class))
}

/// Every node's parent, by node key: what a descendant selector walks up.
fn collect_parents(node: &Handle, parents: &mut HashMap<usize, Handle>) {
    for child in node.children.borrow().iter() {
        parents.insert(node_key(child), node.clone());
        collect_parents(child, parents);
    }
}

/// CSS settles a conflict by specificity first and file order second; sorting the rules once
/// makes applying them in order give the same answer.
fn specificity(selector: &str) -> (u32, u32, u32) {
    let (mut ids, mut classes, mut tags) = (0, 0, 0);
    for compound in selector.split_whitespace().filter(|token| *token != ">") {
        ids += compound.matches('#').count() as u32;
        classes += (compound.matches('.').count() + compound.matches('[').count() + compound.matches(':').count()) as u32;
        if compound.starts_with(|c: char| c.is_ascii_alphabetic()) { tags += 1; }
    }
    (ids, classes, tags)
}

fn collect_footnotes(node: &Handle, out: &mut Vec<(String, Handle)>) {
    if let Some(tag) = tag_name(node) {
        let id = attribute(node, "id");
        let epub_type = attribute(node, "epub:type").unwrap_or_default();
        let typed = tag == "aside" && epub_type.split_whitespace().any(|v| v == "footnote");
        let common = matches!(tag, "aside" | "div" | "li" | "section") && id.as_deref().is_some_and(|id| {
            let id = id.to_ascii_lowercase();
            id.starts_with("fn") || id.starts_with("footnote") || id.starts_with("note")
        });
        if (typed || common) && let Some(id) = id {
            out.push((id, node.clone()));
            return;
        }
    }
    for child in node.children.borrow().iter() { collect_footnotes(child, out); }
}

fn find_element(node: &Handle, tag: &str) -> Option<Handle> {
    if tag_name(node) == Some(tag) { return Some(node.clone()); }
    for child in node.children.borrow().iter() {
        if let Some(found) = find_element(child, tag) { return Some(found); }
    }
    None
}

fn collect_elements(node: &Handle, tag: &str, out: &mut Vec<Handle>) {
    for child in node.children.borrow().iter() {
        if tag_name(child) == Some(tag) { out.push(child.clone()); }
        collect_elements(child, tag, out);
    }
}

fn tag_name(node: &Handle) -> Option<&str> {
    match &node.data { NodeData::Element { name, .. } => Some(name.local.as_ref()), _ => None }
}

fn attribute(node: &Handle, name: &str) -> Option<String> {
    let NodeData::Element { attrs, .. } = &node.data else { return None; };
    let attrs = attrs.borrow();
    let exact = attrs.iter().find(|attr| attr.name.local.as_ref() == name);
    let fallback = if name == "xlink:href" {
        attrs.iter().find(|attr| attr.name.local.as_ref() == "href")
    } else { None };
    exact.or(fallback).map(|attr| attr.value.to_string())
}

fn raw_text(node: &Handle) -> String {
    match &node.data {
        NodeData::Text { contents } => contents.borrow().to_string(),
        NodeData::Element { name, .. } if matches!(name.local.as_ref(), "script" | "style") => String::new(),
        _ => {
            let mut out = String::new();
            for child in node.children.borrow().iter() { out.push_str(&raw_text(child)); }
            out
        }
    }
}

fn collapse_space(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn span_attribute(node: &Handle, name: &str) -> u16 {
    attribute(node, name).and_then(|v| v.parse::<u16>().ok()).filter(|&v| v > 0).unwrap_or(1)
}

fn node_key(node: &Handle) -> usize { Rc::as_ptr(node) as usize }
