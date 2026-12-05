use crate::reader::paged::{BlockLayout, PageSlice, compute_pages, page_containing};
use crate::reader::viewport::{block_metrics, display_block, gap_for, is_atomic, measure_text};
use gpui::Window;
use quiet_reader::{BlockKind, BookChapter, TextAnchor, TypographyConfig};
use std::ops::Range;

#[derive(Clone, Debug)]
pub struct MeasuredBlock {
    pub rows: Vec<Range<usize>>,
    pub prefix: usize,
    pub layout: BlockLayout,
}

#[derive(Clone, Debug, PartialEq)]
struct ReflowKey { href: String, width: u32, height: u32, typography: TypographyConfig }

#[derive(Default)]
pub struct PagedViewport {
    pub pages: Vec<PageSlice>,
    pub page: usize,
    pub columns: usize,
    pub measured: Vec<MeasuredBlock>,
    key: Option<ReflowKey>,
}

impl PagedViewport {
    pub fn invalidate(&mut self) { self.key = None; }

    pub fn reflow(&mut self, chapter: &BookChapter, typography: &TypographyConfig, viewport_width: f32, viewport_height: f32, window: &Window) {
        let columns = if viewport_width >= 1100. { 2 } else { 1 };
        let col_width = ((viewport_width - if columns == 2 { 16. } else { 0. }) / columns as f32).min(typography.content_width);
        let width = (col_width - 56.).max(160.);
        let page_height = (viewport_height - 48.).max(80.);
        let key = ReflowKey { href: chapter.href.clone(), width: width.to_bits(), height: page_height.to_bits(), typography: typography.clone() };
        if self.key.as_ref() == Some(&key) && self.columns == columns && !self.pages.is_empty() { return }
        let anchor = self.top_anchor(chapter);
        self.columns = columns;
        self.measured = chapter.blocks.iter().enumerate().map(|(ix, block)| {
            let (_, line_height, _, _) = block_metrics(block, typography);
            let (gap_before, gap_after) = gap_for(block, typography);
            if is_atomic(block) {
                let height = match &block.kind {
                    BlockKind::Image { .. } => (width * 0.66).min(page_height),
                    BlockKind::Table(table) => ((table.headers.len() + table.rows.len()).max(1) as f32 * line_height + 16.).min(page_height),
                    BlockKind::Divider => 24.,
                    _ => line_height,
                };
                return MeasuredBlock { rows: vec![], prefix: 0, layout: BlockLayout { lines: 0, line_height, gap_before, gap_after, atomic: true, height: Some(height) } };
            }
            let measure_w = match &block.kind {
                BlockKind::Blockquote => (width - 17.).max(120.),
                BlockKind::CodeBlock { .. } => (width - 28.).max(120.),
                _ => width,
            };
            let display = display_block(block, ix, typography, &[], None, None);
            let rows = measure_text(&display, measure_w, window);
            MeasuredBlock { prefix: display.prefix, rows: rows.clone(), layout: BlockLayout { lines: rows.len(), line_height, gap_before, gap_after, atomic: false, height: None } }
        }).collect();
        self.pages = compute_pages(&self.measured.iter().map(|m| m.layout).collect::<Vec<_>>(), page_height, columns);
        self.key = Some(key);
        self.go_to(&anchor);
    }

    pub fn top_anchor(&self, chapter: &BookChapter) -> TextAnchor {
        let slice = self.pages.get(self.page).copied().unwrap_or_default();
        let (block, utf8) = self.measured.get(slice.start_block).map(|m| {
            let display = m.rows.get(slice.start_line).map_or(0, |r| r.start);
            (slice.start_block, display.saturating_sub(m.prefix))
        }).unwrap_or((0, 0));
        TextAnchor { spine_href: chapter.href.clone(), start_block: block, start_utf8: utf8, end_block: block, end_utf8: utf8, ..Default::default() }
    }

    pub fn go_to(&mut self, anchor: &TextAnchor) {
        let Some(block) = self.measured.get(anchor.start_block) else { self.page = 0; return };
        let display = block.prefix + anchor.start_utf8;
        let line = block.rows.iter().position(|r| display >= r.start && display <= r.end).unwrap_or(0);
        self.page = page_containing(&self.pages, anchor.start_block, line).unwrap_or(0);
        if self.columns > 1 { self.page -= self.page % self.columns; }
    }

    pub fn text_range_on(&self, page: usize, block: usize) -> Option<Range<usize>> {
        let slice = self.pages.get(page)?;
        if block < slice.start_block || block > slice.end_block { return None }
        let measured = self.measured.get(block)?;
        if measured.layout.atomic { return Some(0..0); }
        let start_line = if block == slice.start_block { slice.start_line } else { 0 };
        let end_line = if block == slice.end_block { slice.end_line } else { measured.rows.len() };
        let start = measured.rows.get(start_line).map_or(0, |r| r.start);
        let end = if end_line == 0 { 0 } else { measured.rows.get(end_line - 1).map_or(start, |r| r.end) };
        Some(start..end)
    }

    pub fn group(&self) -> Range<usize> { self.page..(self.page + self.columns.max(1)).min(self.pages.len()) }
    pub fn page_group_count(&self) -> usize { self.pages.len().div_ceil(self.columns.max(1)).max(1) }
    pub fn page_group(&self) -> usize { self.page / self.columns.max(1) + 1 }

    pub fn next(&mut self) -> bool {
        let step = self.columns.max(1);
        if self.page + step >= self.pages.len() { return false }
        self.page += step;
        true
    }

    pub fn previous(&mut self) -> bool {
        let step = self.columns.max(1);
        if self.page < step { return false }
        self.page -= step;
        true
    }
}
