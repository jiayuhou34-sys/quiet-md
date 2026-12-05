#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PageSlice {
    pub start_block: usize,
    pub start_line: usize,
    /// Exclusive; an atomic block has equal start/end line indices.
    pub end_block: usize,
    pub end_line: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BlockLayout {
    pub lines: usize,
    pub line_height: f32,
    pub gap_before: f32,
    pub gap_after: f32,
    pub atomic: bool,
    pub height: Option<f32>,
}

pub fn compute_pages(blocks: &[BlockLayout], viewport_height: f32, _columns: usize) -> Vec<PageSlice> {
    if blocks.is_empty() { return vec![PageSlice::default()] }
    let room = viewport_height.max(1.);
    let mut pages = vec![];
    let mut page = PageSlice::default();
    let mut y = 0.;
    let mut occupied = false;
    let mut trailing = 0.;
    let close = |page: PageSlice, pages: &mut Vec<PageSlice>, occupied: &mut bool, y: &mut f32, trailing: &mut f32| {
        if *occupied { pages.push(page); }
        *occupied = false;
        *y = 0.;
        *trailing = 0.;
    };
    for (ix, b) in blocks.iter().enumerate() {
        let before = if occupied { b.gap_before.max(trailing) } else { 0. };
        if b.atomic || b.lines == 0 {
            let h = b.height.unwrap_or_else(|| (b.lines.max(1) as f32 * b.line_height).max(1.));
            if occupied && y + before + h > room { close(page, &mut pages, &mut occupied, &mut y, &mut trailing); }
            if !occupied { page = PageSlice { start_block: ix, start_line: 0, end_block: ix, end_line: 0 }; }
            page.end_block = ix;
            page.end_line = 0;
            y += (if occupied { before } else { 0. }) + h;
            occupied = true;
            trailing = b.gap_after;
            if y >= room { close(page, &mut pages, &mut occupied, &mut y, &mut trailing); }
            continue;
        }
        for line in 0..b.lines {
            if occupied && line == 0 { y += before; }
            if occupied && y + b.line_height > room {
                page.end_block = if line == 0 { ix.saturating_sub(1) } else { ix };
                page.end_line = if line == 0 { blocks.get(ix.saturating_sub(1)).map_or(0, |b| b.lines) } else { line };
                close(page, &mut pages, &mut occupied, &mut y, &mut trailing);
            }
            if !occupied { page = PageSlice { start_block: ix, start_line: line, end_block: ix, end_line: line + 1 }; }
            y += b.line_height.max(1.);
            page.end_block = ix;
            page.end_line = line + 1;
            occupied = true;
        }
        trailing = b.gap_after;
        if y >= room { close(page, &mut pages, &mut occupied, &mut y, &mut trailing); }
    }
    close(page, &mut pages, &mut occupied, &mut y, &mut trailing);
    if pages.is_empty() { pages.push(PageSlice::default()); }
    pages
}

pub fn page_containing(pages: &[PageSlice], block: usize, line: usize) -> Option<usize> {
    pages.iter().position(|p| {
        if block < p.start_block || block > p.end_block { return false }
        if block == p.start_block && line < p.start_line { return false }
        if block == p.end_block {
            if p.end_line == 0 { return line == 0 }
            if p.start_block == p.end_block && p.start_line == p.end_line { return line == p.start_line }
            if line >= p.end_line { return false }
        }
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: usize) -> BlockLayout {
        BlockLayout { lines, line_height: 20., gap_before: 0., gap_after: 0., atomic: false, height: None }
    }

    #[test]
    fn slices_never_split_a_text_line() {
        let pages = compute_pages(&[text(3), text(4)], 50., 1);
        assert_eq!(pages, vec![
            PageSlice { start_block: 0, start_line: 0, end_block: 0, end_line: 2 },
            PageSlice { start_block: 0, start_line: 2, end_block: 1, end_line: 1 },
            PageSlice { start_block: 1, start_line: 1, end_block: 1, end_line: 3 },
            PageSlice { start_block: 1, start_line: 3, end_block: 1, end_line: 4 },
        ]);
        assert_eq!(page_containing(&pages, 0, 2), Some(1));
        assert_eq!(page_containing(&pages, 1, 3), Some(3));
    }

    #[test]
    fn atomic_blocks_stay_whole_even_when_taller_than_a_page() {
        let image = BlockLayout { lines: 0, line_height: 0., gap_before: 10., gap_after: 10., atomic: true, height: Some(140.) };
        let pages = compute_pages(&[text(2), image, text(1)], 100., 1);
        assert_eq!(pages[0], PageSlice { start_block: 0, start_line: 0, end_block: 0, end_line: 2 });
        assert_eq!(pages[1], PageSlice { start_block: 1, start_line: 0, end_block: 1, end_line: 0 });
        assert_eq!(pages[2], PageSlice { start_block: 2, start_line: 0, end_block: 2, end_line: 1 });
    }

    #[test]
    fn finds_an_atomic_block_at_a_pages_end() {
        let image = BlockLayout { lines: 0, line_height: 0., atomic: true, height: Some(50.), ..Default::default() };
        let last = BlockLayout { lines: 1, line_height: 20., gap_before: 30., ..Default::default() };
        let pages = compute_pages(&[text(2), image, last], 100., 1);
        assert_eq!(pages[0].end_block, 1);
        assert_eq!(page_containing(&pages, 1, 0), Some(0));
    }

    #[test]
    fn empty_chapter_has_one_page_and_columns_keep_reading_order() {
        assert_eq!(compute_pages(&[], 100., 2), vec![PageSlice::default()]);
        let pages = compute_pages(&[text(8)], 40., 2);
        assert_eq!(pages.len(), 4);
        assert_eq!(page_containing(&pages, 0, 6), Some(3));
    }
}
