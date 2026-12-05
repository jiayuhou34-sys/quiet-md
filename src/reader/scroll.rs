use gpui::{ListAlignment, ListOffset, ListState, px};
use quiet_reader::{BookChapter, TextAnchor};

pub struct ScrollViewport {
    pub list: ListState,
    chapter_href: String,
}

impl Default for ScrollViewport {
    fn default() -> Self { Self { list: ListState::new(0, ListAlignment::Top, px(600.)), chapter_href: String::new() } }
}

impl ScrollViewport {
    pub fn sync_chapter(&mut self, chapter: &BookChapter) {
        if self.chapter_href == chapter.href { return }
        self.chapter_href = chapter.href.clone();
        self.list.reset(chapter.blocks.len() + 1);
    }

    pub fn top_anchor(&self, chapter: &BookChapter) -> TextAnchor {
        let top = self.list.logical_scroll_top();
        let block = top.item_ix.min(chapter.blocks.len().saturating_sub(1));
        TextAnchor {
            spine_href: chapter.href.clone(),
            start_block: block,
            start_utf8: 0,
            end_block: block,
            end_utf8: 0,
            ..Default::default()
        }
    }

    pub fn go_to(&mut self, anchor: &TextAnchor) {
        self.list.scroll_to(ListOffset { item_ix: anchor.start_block, offset_in_item: px(0.) });
    }

    pub fn scroll_lines(&self, lines: f32) { self.list.scroll_by(px(lines * 32.)); }
    pub fn scroll_pages(&self, pages: f32) { self.list.scroll_by(self.list.viewport_bounds().size.height * pages); }

    pub fn fraction(&self) -> f32 {
        let (offset, content, viewport) = self.list.estimated_scroll_metrics();
        let max = (content - viewport).max(px(0.));
        if max == px(0.) { 0. } else { (offset / max).clamp(0., 1.) }
    }

    pub fn at_end(&self) -> bool {
        let (offset, content, viewport) = self.list.estimated_scroll_metrics();
        offset >= content - viewport - px(2.)
    }

    pub fn at_start(&self) -> bool { self.list.logical_scroll_top().item_ix == 0 && self.list.logical_scroll_top().offset_in_item == px(0.) }

}
