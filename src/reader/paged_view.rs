use crate::reader::images;
use crate::reader::layout::{PagedLayout, desired_paged_columns, paged_layout, resolve_paged_columns};
use crate::reader::paged::{BlockLayout, PageSlice, compute_pages, page_containing};
use crate::reader::viewport::{block_metrics, display_block, gap_for, is_atomic, measure_text};
use gpui::Window;
use quiet_reader::{BlockKind, BookChapter, TextAnchor, TypographyConfig};
use std::collections::HashMap;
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
    pub layout: PagedLayout,
    pub measured: Vec<MeasuredBlock>,
    key: Option<ReflowKey>,
}

pub fn text_range_in(pages: &[PageSlice], measured: &[MeasuredBlock], page: usize, block: usize) -> Option<Range<usize>> {
    let slice = pages.get(page)?;
    if block < slice.start_block || block > slice.end_block { return None }
    let measured = measured.get(block)?;
    if measured.layout.atomic { return Some(0..0); }
    let start_line = if block == slice.start_block { slice.start_line } else { 0 };
    let end_line = if block == slice.end_block { slice.end_line } else { measured.rows.len() };
    let start = measured.rows.get(start_line).map_or(0, |r| r.start);
    let end = if end_line == 0 { 0 } else { measured.rows.get(end_line - 1).map_or(start, |r| r.end) };
    Some(start..end)
}

fn measure_chapter(chapter: &BookChapter, typography: &TypographyConfig, layout: PagedLayout, sizes: &HashMap<String, Option<(f32, f32)>>, window: &Window) -> (Vec<MeasuredBlock>, Vec<PageSlice>) {
    let width = layout.text_width;
    let page_height = layout.page_height;
    let cover = images::is_image_only_chapter(chapter);
    let measured: Vec<MeasuredBlock> = chapter.blocks.iter().enumerate().map(|(ix, block)| {
        let (_, line_height, _, _) = block_metrics(block, typography);
        let (gap_before, gap_after) = gap_for(block, typography);
        if is_atomic(block) {
            let height = match &block.kind {
                BlockKind::Image { href, caption, .. } => {
                    let area = images::paged_box(&layout, cover).with_caption(caption.is_some());
                    let drawn = sizes.get(href).copied().flatten().and_then(|natural| images::display_size(natural, area)).map_or(layout.image_max_height, |(_, height)| height);
                    (drawn + if caption.is_some() { images::CAPTION_HEIGHT } else { 0. }).min(page_height)
                }
                BlockKind::Table(table) => ((table.headers.len() + table.rows.len()).max(1) as f32 * (line_height + 16.) + 4.).min(page_height),
                BlockKind::Divider => 25.,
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
        let extra = if matches!(block.kind, BlockKind::CodeBlock { .. }) { 12. } else { 0. };
        MeasuredBlock {
            prefix: display.prefix,
            rows: rows.clone(),
            layout: BlockLayout { lines: rows.len(), line_height, gap_before: gap_before + extra, gap_after: gap_after + extra, atomic: false, height: None },
        }
    }).collect();
    let pages = compute_pages(&measured.iter().map(|m| m.layout).collect::<Vec<_>>(), page_height, layout.columns);
    (measured, pages)
}

impl PagedViewport {
    pub fn invalidate(&mut self) { self.key = None; }

    pub fn reflow(&mut self, chapter: &BookChapter, typography: &TypographyConfig, viewport_width: f32, viewport_height: f32, sizes: &HashMap<String, Option<(f32, f32)>>, window: &Window) {
        let vw = viewport_width.max(240.);
        let vh = viewport_height.max(200.);
        let key = ReflowKey { href: chapter.href.clone(), width: vw.to_bits(), height: vh.to_bits(), typography: typography.clone() };
        if self.key.as_ref() == Some(&key) && !self.pages.is_empty() { return }
        let preserve = self.key.as_ref().is_some_and(|k| k.href == chapter.href) && !self.pages.is_empty();
        let anchor = preserve.then(|| self.top_anchor(chapter));
        let initial_cols = desired_paged_columns(vw);
        let initial_layout = paged_layout(vw, vh, initial_cols);
        let (measured, pages) = measure_chapter(chapter, typography, initial_layout, sizes, window);
        let resolved_cols = resolve_paged_columns(vw, pages.len());
        let (layout, measured, pages) = if resolved_cols != initial_layout.columns {
            let single_layout = paged_layout(vw, vh, resolved_cols);
            let (m, p) = measure_chapter(chapter, typography, single_layout, sizes, window);
            (single_layout, m, p)
        } else {
            (initial_layout, measured, pages)
        };
        self.layout = layout;
        self.columns = layout.columns;
        self.measured = measured;
        self.pages = pages;
        self.key = Some(key);
        if let Some(anchor) = anchor { self.go_to(&anchor); } else { self.page = 0; }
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

    pub fn go_to_last(&mut self) {
        let step = self.columns.max(1);
        let last = self.pages.len().saturating_sub(1);
        self.page = last - (last % step);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_to_last_aligns_to_spread_start_in_single_and_dual_column_modes() {
        let mut vp = PagedViewport {
            pages: vec![PageSlice::default(); 5],
            page: 0,
            columns: 2,
            ..Default::default()
        };
        vp.go_to_last();
        assert_eq!(vp.page, 4);
        assert_eq!(vp.group(), 4..5);

        vp.pages = vec![PageSlice::default(); 4];
        vp.go_to_last();
        assert_eq!(vp.page, 2);
        assert_eq!(vp.group(), 2..4);

        vp.columns = 1;
        vp.go_to_last();
        assert_eq!(vp.page, 3);
        assert_eq!(vp.group(), 3..4);
    }

    #[test]
    fn text_range_in_extracts_exact_utf8_slice_for_split_blocks() {
        let pages = vec![
            PageSlice { start_block: 0, start_line: 0, end_block: 0, end_line: 2 },
            PageSlice { start_block: 0, start_line: 2, end_block: 0, end_line: 3 },
        ];
        let measured = vec![MeasuredBlock {
            rows: vec![0..10, 10..22, 22..35],
            prefix: 0,
            layout: BlockLayout { lines: 3, line_height: 24., ..Default::default() },
        }];
        assert_eq!(text_range_in(&pages, &measured, 0, 0), Some(0..22));
        assert_eq!(text_range_in(&pages, &measured, 1, 0), Some(22..35));
        assert_eq!(text_range_in(&pages, &measured, 0, 1), None);
    }
}
