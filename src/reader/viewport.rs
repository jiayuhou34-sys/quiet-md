use crate::editor_theme::{self as doc, Theme};
use crate::reader::selection::{TextPosition, anchor_range_in_block};
use gpui::*;
use quiet_reader::{Annotation, BlockKind, BookBlock, HighlightColor, InlineSpan, InlineLink, TextAlign, TextAnchor, TextMarks, TypographyConfig};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

#[derive(Clone)]
pub struct TextHit {
    pub layout: TextLayout,
    pub bounds: Bounds<Pixels>,
    pub display_start: usize,
    pub prefix: usize,
    pub source_len: usize,
}

impl TextHit {
    pub fn position(&self, at: Point<Pixels>) -> TextPosition {
        let local = self.layout.index_for_position(at).unwrap_or_else(|nearest| nearest);
        let display = self.display_start + local.min(self.layout.len());
        TextPosition { block: 0, utf8: display.saturating_sub(self.prefix).min(self.source_len) }
    }

    pub fn source_bounds(&self, start: usize, end: usize) -> Option<Bounds<Pixels>> {
        let a = self.layout.position_for_index((self.prefix + start).checked_sub(self.display_start)?)?;
        let b = self.layout.position_for_index((self.prefix + end).checked_sub(self.display_start)?)?;
        Some(Bounds::from_corners(point(a.x.min(b.x), a.y.min(b.y)), point(a.x.max(b.x), b.y.max(a.y) + self.layout.line_height())))
    }
}

pub type HitMap = Rc<RefCell<BTreeMap<usize, TextHit>>>;

pub fn hit_at(hits: &HitMap, at: Point<Pixels>) -> Option<TextPosition> {
    let hits = hits.borrow();
    let (block, hit) = hits.iter().filter(|(_, h)| h.bounds.contains(&at)).max_by_key(|(block, _)| **block)?;
    let mut p = hit.position(at);
    p.block = *block;
    Some(p)
}

pub fn nearest_hit_at(hits: &HitMap, at: Point<Pixels>) -> Option<TextPosition> {
    if let Some(hit) = hit_at(hits, at) { return Some(hit) }
    let hits = hits.borrow();
    let (block, hit) = hits.iter().min_by(|(_, a), (_, b)| {
        let distance = |h: &TextHit| {
            let b = h.bounds;
            let dx: f32 = (b.left() - at.x).max(at.x - b.right()).max(px(0.)).into();
            let dy: f32 = (b.top() - at.y).max(at.y - b.bottom()).max(px(0.)).into();
            dx * dx + dy * dy
        };
        distance(a).total_cmp(&distance(b))
    })?;
    let mut p = hit.position(at);
    p.block = *block;
    Some(p)
}

/// The rect an anchor covers of what is drawn: both ends' line boxes, else the one end that is
/// drawn, else the box of the first block of it that is. An anchor that runs over a page break has
/// only one end on the page, and one that runs over several blocks may have neither.
fn span(head: Option<Bounds<Pixels>>, tail: Option<Bounds<Pixels>>, block: Option<Bounds<Pixels>>) -> Option<Bounds<Pixels>> {
    match (head, tail) {
        (Some(a), Some(b)) => Some(Bounds::from_corners(point(a.left().min(b.left()), a.top().min(b.top())), point(a.right().max(b.right()), a.bottom().max(b.bottom())))),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => block,
    }
}

pub fn anchor_bounds(hits: &HitMap, anchor: &TextAnchor) -> Option<Bounds<Pixels>> {
    let hits = hits.borrow();
    let head = hits.get(&anchor.start_block).and_then(|h| h.source_bounds(anchor.start_utf8, anchor.start_utf8));
    let tail = hits.get(&anchor.end_block).and_then(|h| h.source_bounds(anchor.end_utf8, anchor.end_utf8));
    span(head, tail, hits.range(anchor.start_block..=anchor.end_block).next().map(|(_, h)| h.bounds))
}

pub fn highlight_fill(color: HighlightColor) -> Hsla {
    let i = match color { HighlightColor::Yellow => 2, HighlightColor::Green => 1, HighlightColor::Blue => 0, HighlightColor::Pink => 5, HighlightColor::Purple => 6 };
    let (fill, _) = crate::design::chip::colors(i);
    crate::design::alpha(fill, if crate::theme::dark() { 0.55 } else { 0.45 })
}

pub fn highlight_ink(color: HighlightColor) -> Hsla {
    let i = match color { HighlightColor::Yellow => 2, HighlightColor::Green => 1, HighlightColor::Blue => 0, HighlightColor::Pink => 5, HighlightColor::Purple => 6 };
    crate::design::chip::colors(i).1
}

pub fn typography_from_quiet() -> TypographyConfig {
    let size = doc::body_size();
    TypographyConfig {
        font_family: doc::body_font().into(),
        font_size: size,
        line_height: (doc::body_line() / size.max(1.)).max(1.),
        content_width: doc::style().num("page.width").max(320.),
        paragraph_spacing: doc::block_gap(),
        text_indent: 0.,
        theme_id: "auto".into(),
    }
}

#[derive(Clone)]
struct Script {
    range: Range<usize>,
    text: String,
    font: Font,
    color: Hsla,
    superscript: bool,
}

#[derive(Clone)]
pub struct DisplayBlock {
    pub text: String,
    pub runs: Vec<TextRun>,
    pub prefix: usize,
    pub font_size: f32,
    pub line_height: f32,
    pub align: TextAlign,
    scripts: Vec<Script>,
}

fn marker(block: &BookBlock) -> String {
    match block.kind {
        BlockKind::ListItem { ordered, depth, number } => {
            let indent = "  ".repeat(depth as usize);
            if ordered { format!("{indent}{}. ", number.unwrap_or(1)) } else { format!("{indent}• ") }
        }
        _ => String::new(),
    }
}

pub fn display_prefix(block: &BookBlock, typography: &TypographyConfig) -> String {
    let mut prefix = marker(block);
    let em = if block.text_indent_em != 0. { block.text_indent_em } else if matches!(block.kind, BlockKind::Paragraph) { typography.text_indent } else { 0. };
    if em > 0. { prefix.push_str(&"\u{3000}".repeat(em.round().max(0.) as usize)); }
    prefix
}

pub fn block_metrics(block: &BookBlock, typography: &TypographyConfig) -> (f32, f32, f32, f32) {
    match block.kind {
        BlockKind::Heading(level) => {
            let scale = match level { 1 => 1.8, 2 => 1.5, 3 => 1.3, 4 => 1.15, _ => 1.05 };
            let size = typography.font_size * scale;
            (size, size * 1.35, typography.paragraph_spacing * 1.5, typography.paragraph_spacing)
        }
        BlockKind::CodeBlock { .. } => (typography.font_size * 0.9, typography.font_size * typography.line_height, typography.paragraph_spacing, typography.paragraph_spacing),
        BlockKind::Image { .. } | BlockKind::Divider | BlockKind::Table(_) => (typography.font_size, typography.font_size * typography.line_height, typography.paragraph_spacing, typography.paragraph_spacing),
        _ => (typography.font_size, typography.font_size * typography.line_height, typography.paragraph_spacing, typography.paragraph_spacing),
    }
}

fn covers(anchor: &TextAnchor, block: usize, start: usize, end: usize) -> bool {
    if anchor.start_block > anchor.end_block { return false }
    let a = if block == anchor.start_block { anchor.start_utf8 } else if block > anchor.start_block { 0 } else { return false };
    let b = if block == anchor.end_block { anchor.end_utf8 } else if block < anchor.end_block { usize::MAX } else { return false };
    start < b && a < end
}

fn marks_at(spans: &[InlineSpan], at: usize) -> TextMarks {
    let mut offset = 0;
    for span in spans {
        let end = offset + span.text.len();
        if at >= offset && at < end { return span.marks.clone(); }
        offset = end;
    }
    TextMarks::default()
}

fn text_run(len: usize, marks: &TextMarks, typography: &TypographyConfig, color: Hsla, background: Option<Hsla>) -> TextRun {
    let family = if marks.code { doc::mono_font().to_string() } else if typography.font_family.is_empty() { doc::body_font().to_string() } else { typography.font_family.clone() };
    let font = Font {
        family: family.into(),
        weight: if marks.bold { FontWeight::BOLD } else { FontWeight::NORMAL },
        style: if marks.italic { FontStyle::Italic } else { FontStyle::Normal },
        ..font(doc::body_font().to_string())
    };
    TextRun {
        len,
        font,
        color,
        background_color: background,
        underline: (marks.underline || marks.link.is_some()).then_some(UnderlineStyle { thickness: px(1.), color: Some(color), wavy: false }),
        strikethrough: marks.strike.then_some(StrikethroughStyle { thickness: px(1.), color: Some(color) }),
    }
}

pub fn display_block(
    block: &BookBlock,
    block_index: usize,
    typography: &TypographyConfig,
    annotations: &[Annotation],
    selection: Option<&TextAnchor>,
    range: Option<Range<usize>>,
) -> DisplayBlock {
    let prefix = display_prefix(block, typography);
    let prefix_len = prefix.len();
    let mut text = prefix;
    text.push_str(&block.plain_text());
    let display_range = range.unwrap_or(0..text.len());
    let (font_size, line_height, _, _) = block_metrics(block, typography);
    let mut cuts = vec![display_range.start, display_range.end];
    let mut offset = prefix_len;
    for span in &block.spans {
        cuts.push(offset.clamp(display_range.start, display_range.end));
        offset += span.text.len();
        cuts.push(offset.clamp(display_range.start, display_range.end));
    }
    let source_text = &text[prefix_len..];
    for anchor in annotations.iter().filter(|a| !a.deleted).map(|a| &a.anchor).chain(selection) {
        if let Some(local) = anchor_range_in_block(anchor, block_index, source_text.len())
            && source_text.is_char_boundary(local.start) && source_text.is_char_boundary(local.end)
        {
            cuts.push((prefix_len + local.start).clamp(display_range.start, display_range.end));
            cuts.push((prefix_len + local.end).clamp(display_range.start, display_range.end));
        }
    }
    cuts.sort();
    cuts.dedup();
    let mut runs = vec![];
    let mut scripts = vec![];
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if a == b { continue }
        let source_a = a.saturating_sub(prefix_len);
        let source_b = b.saturating_sub(prefix_len);
        let marks = if a < prefix_len { TextMarks::default() } else { marks_at(&block.spans, source_a) };
        let mut color = if marks.link.is_some() { Theme::link() } else if marks.code { Theme::text_code() } else { Theme::text() };
        let selected = selection.is_some_and(|s| covers(s, block_index, source_a, source_b));
        let highlighted = annotations.iter().rfind(|ann| !ann.deleted && covers(&ann.anchor, block_index, source_a, source_b));
        let background = if selected { Some(Theme::selection()) } else { highlighted.map(|a| highlight_fill(a.color)) };
        if background.is_some() { color = crate::theme::on_mark(color); }
        let mut run = text_run(b - a, &marks, typography, color, background);
        if let BlockKind::Heading(level) = block.kind {
            run.font.family = doc::heading_font(level).into();
            run.font.weight = doc::heading_weight(level);
        }
        if marks.sup || marks.sub {
            scripts.push(Script { range: a - display_range.start..b - display_range.start, text: text[a..b].to_string(), font: run.font.clone(), color, superscript: marks.sup });
            run.color = transparent_black();
            run.underline = None;
            run.strikethrough = None;
        }
        runs.push(run);
    }
    let shown = text.get(display_range.clone()).unwrap_or_default().to_string();
    DisplayBlock { text: shown, runs, prefix: prefix_len, font_size, line_height, align: block.align, scripts }
}

struct HitTarget {
    hits: HitMap,
    block: usize,
    display_start: usize,
    prefix: usize,
    source_len: usize,
}

pub struct ReaderText {
    text: StyledText,
    scripts: Vec<Script>,
    font_size: f32,
    hit: Option<HitTarget>,
}

pub struct ScriptPlacement { line: ShapedLine, at: Point<Pixels>, height: Pixels }

impl Element for ReaderText {
    type RequestLayoutState = ();
    type PrepaintState = Vec<ScriptPlacement>;

    fn id(&self) -> Option<ElementId> { None }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> { None }

    fn request_layout(&mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, Self::RequestLayoutState) {
        self.text.request_layout(id, inspector, window, cx)
    }

    fn prepaint(&mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>, bounds: Bounds<Pixels>, state: &mut Self::RequestLayoutState, window: &mut Window, cx: &mut App) -> Self::PrepaintState {
        self.text.prepaint(id, inspector, bounds, state, window, cx);
        let size = px(self.font_size * 0.75);
        let layout = self.text.layout().clone();
        if let Some(target) = &self.hit {
            target.hits.borrow_mut().insert(target.block, TextHit {
                layout: layout.clone(),
                bounds,
                display_start: target.display_start,
                prefix: target.prefix,
                source_len: target.source_len,
            });
        }
        self.scripts.iter().filter_map(|script| {
            let at = layout.position_for_index(script.range.start)?;
            let text = crate::reader::content::script_line_text(&script.text);
            let runs = [TextRun { len: text.len(), font: script.font.clone(), color: script.color, ..Default::default() }];
            let line = window.text_system().shape_line(text.into(), size, &runs, None);
            let shift = if script.superscript { px(0.) } else { layout.line_height() * 0.28 };
            Some(ScriptPlacement { line, at: at + point(px(0.), shift), height: size * 1.25 })
        }).collect()
    }

    fn paint(&mut self, id: Option<&GlobalElementId>, inspector: Option<&InspectorElementId>, bounds: Bounds<Pixels>, state: &mut Self::RequestLayoutState, prepaint: &mut Self::PrepaintState, window: &mut Window, cx: &mut App) {
        self.text.paint(id, inspector, bounds, state, &mut (), window, cx);
        for script in prepaint {
            let _ = script.line.paint(script.at, script.height, gpui::TextAlign::Left, None, window, cx);
        }
    }
}

pub fn text_element(display: &DisplayBlock, block: usize, display_start: usize, source_len: usize, hits: Option<&HitMap>) -> ReaderText {
    let styled = StyledText::new(display.text.clone()).with_runs(display.runs.clone());
    let hit = hits.map(|hits| HitTarget { hits: hits.clone(), block, display_start, prefix: display.prefix, source_len });
    ReaderText { text: styled, scripts: display.scripts.clone(), font_size: display.font_size, hit }
}

pub fn inline_text(spans: &[InlineSpan], typography: &TypographyConfig) -> ReaderText {
    let block = BookBlock {
        index: 0,
        dom_path: String::new(),
        kind: BlockKind::Paragraph,
        align: TextAlign::Start,
        text_indent_em: 0.,
        spans: spans.to_vec(),
        children: vec![],
    };
    let display = display_block(&block, 0, typography, &[], None, None);
    let styled = StyledText::new(display.text.clone()).with_runs(display.runs.clone());
    ReaderText { text: styled, scripts: display.scripts.clone(), font_size: display.font_size, hit: None }
}

pub fn text_container(display: &DisplayBlock, block: usize, display_start: usize, source_len: usize, hits: Option<&HitMap>) -> Div {
    let align = match display.align { TextAlign::Start | TextAlign::Justify => gpui::TextAlign::Left, TextAlign::Center => gpui::TextAlign::Center, TextAlign::End => gpui::TextAlign::Right };
    div().w_full().text_size(px(display.font_size)).line_height(px(display.line_height)).text_align(align).child(text_element(display, block, display_start, source_len, hits))
}

pub fn measure_text(display: &DisplayBlock, width: f32, window: &Window) -> Vec<Range<usize>> {
    let Ok(lines) = window.text_system().shape_text(display.text.clone().into(), px(display.font_size), &display.runs, Some(px(width.max(1.))), None) else { return vec![] };
    let mut rows = vec![];
    let mut hard_start = 0;
    for line in lines {
        let mut starts = vec![0];
        for b in line.wrap_boundaries() {
            starts.push(line.unwrapped_layout.runs[b.run_ix].glyphs[b.glyph_ix].index);
        }
        starts.push(line.len());
        for w in starts.windows(2) { rows.push(hard_start + w[0]..hard_start + w[1]); }
        hard_start += line.len() + 1;
    }
    rows
}

pub fn gap_for(block: &BookBlock, typography: &TypographyConfig) -> (f32, f32) {
    let (_, _, before, after) = block_metrics(block, typography);
    (before, after)
}

pub fn is_atomic(block: &BookBlock) -> bool { matches!(block.kind, BlockKind::Image { .. } | BlockKind::Table(_) | BlockKind::Divider) }

pub fn inline_link_at(block: &BookBlock, utf8: usize) -> Option<InlineLink> {
    let mut offset = 0;
    for span in &block.spans {
        let end = offset + span.text.len();
        if utf8 >= offset && utf8 < end { return span.marks.link.clone(); }
        offset = end;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::span;
    use gpui::{Bounds, Pixels, point, px, size};

    fn b(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> { Bounds::new(point(px(x), px(y)), size(px(w), px(h))) }

    #[test]
    fn span_unions_the_two_ends_it_is_given() {
        assert_eq!(span(Some(b(10., 20., 30., 16.)), Some(b(100., 60., 40., 16.)), None), Some(b(10., 20., 130., 56.)));
        assert_eq!(span(Some(b(10., 20., 30., 16.)), Some(b(100., 60., 40., 16.)), Some(b(0., 0., 400., 300.))), Some(b(10., 20., 130., 56.)));
    }

    #[test]
    fn span_takes_the_drawn_end_then_the_block() {
        assert_eq!(span(Some(b(10., 20., 30., 16.)), None, Some(b(0., 0., 400., 300.))), Some(b(10., 20., 30., 16.)));
        assert_eq!(span(None, Some(b(100., 60., 40., 16.)), Some(b(0., 0., 400., 300.))), Some(b(100., 60., 40., 16.)));
        assert_eq!(span(None, None, Some(b(0., 0., 400., 300.))), Some(b(0., 0., 400., 300.)));
        assert_eq!(span(None, None, None), None);
    }
}
