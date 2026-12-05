use crate::design::{Badge, Button, color};
use crate::reader::highlights::{ChapterMarks, chapter_counts};
use crate::reader::{ReaderView, SafeAreaInsets};
use gpui::{prelude::FluentBuilder, *};
use quiet_reader::{ReaderChromeMode, TocItem};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct TocDrawer {
    pub open: bool,
    collapsed: BTreeSet<String>,
    scroll: ScrollHandle,
}

fn own_spine_index(item_spine: Option<usize>, parent_spine: Option<usize>) -> Option<usize> {
    item_spine.filter(|spine| Some(*spine) != parent_spine)
}

impl TocDrawer {
    fn row(&mut self, item: &TocItem, path: &[usize], parent_spine: Option<usize>, counts: &BTreeMap<usize, ChapterMarks>, current: usize, mode: ReaderChromeMode, cx: &mut Context<ReaderView>) -> AnyElement {
        let depth = path.len().saturating_sub(1);
        let key = crate::reader::content::toc_key(item, path);
        let collapsed = self.collapsed.contains(&key);
        let has_children = !item.children.is_empty();
        let own_spine = own_spine_index(item.spine_index, parent_spine);
        let count = own_spine.and_then(|i| counts.get(&i)).copied().unwrap_or_default();
        let title = item.title.clone();
        let mut row = div().id(format!("reader-toc-row-{key}")).w_full().min_h(px(32.)).pl(px(8. + depth as f32 * 14.)).pr(px(8.)).flex().items_center().gap(px(4.))
            .rounded(px(crate::design::G.menu_row_r)).cursor_default().text_color(color::foreground())
            .when(own_spine == Some(current), |d| d.bg(color::muted()))
            .hover(|s| s.bg(color::accent()));
        if has_children {
            row = row.child(Button::ghost(format!("reader-toc-fold-{key}")).sized(crate::design::ButtonSize::Xs).icon(if collapsed { "chevron-right" } else { "chevron-down" })
                .on_click(cx.listener(move |reader, _, _, cx| {
                    if !reader.toc.collapsed.remove(&key) { reader.toc.collapsed.insert(key.clone()); }
                    cx.notify();
                })));
        } else {
            row = row.child(div().w(px(24.)).flex_none());
        }
        row = row.child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(title));
        if count.highlights > 0 {
            row = row.child(Badge::new(if count.notes > 0 { format!("{} / {}", count.highlights, count.notes) } else { count.highlights.to_string() }));
        }
        if let Some(spine) = item.spine_index {
            row = row.on_click(cx.listener(move |reader, _, _, cx| {
                reader.go_to_spine(spine, cx);
                if mode == ReaderChromeMode::Compact { reader.toc.open = false; }
                cx.notify();
            }));
        }
        let mut out = div().flex().flex_col().child(row);
        if has_children && !collapsed {
            let child_parent = item.spine_index.or(parent_spine);
            for (index, child) in item.children.iter().enumerate() {
                let mut child_path = path.to_vec();
                child_path.push(index);
                out = out.child(self.row(child, &child_path, child_parent, counts, current, mode, cx));
            }
        }
        out.into_any_element()
    }

    pub fn render(&mut self, reader: &ReaderView, mode: ReaderChromeMode, safe: SafeAreaInsets, cx: &mut Context<ReaderView>) -> AnyElement {
        let snapshot = reader.engine.snapshot();
        let counts = chapter_counts(&snapshot.annotations);
        let mut list = div().flex().flex_col().gap(px(1.)).p(px(8.));
        for (index, item) in snapshot.toc.iter().enumerate() { list = list.child(self.row(item, &[index], None, &counts, snapshot.current_spine, mode, cx)); }
        let body = div().id("reader-toc-scroll").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll).child(list).child(crate::design::scroll::bar("reader-toc", &self.scroll, 0.));
        let panel = div().flex().flex_col().bg(color::popover()).font_family(crate::theme::ui_family()).text_size(px(crate::design::G.text))
            .child(div().h(px(44.)).px(px(16.)).flex_none().flex().items_center().justify_between()
                .child(crate::settings::tr("目录", "Contents"))
                .child(Button::ghost("reader-toc-close").icon("x").on_click(cx.listener(|reader, _, _, cx| { reader.toc.open = false; cx.notify(); }))))
            .child(body);
        match mode {
            ReaderChromeMode::Desktop => panel.w(px(280.)).h_full().flex_none().shadow(crate::design::shadow::plane()).into_any_element(),
            ReaderChromeMode::Compact => deferred(div().absolute().left_0().right_0().bottom_0().max_h(relative(0.55)).pl(px(safe.left)).pr(px(safe.right)).pb(px(safe.bottom))
                .child(panel.w_full().max_h(relative(1.)).rounded_t(px(crate::design::R + 4.)).shadow(crate::design::shadow::popover()))).with_priority(3).into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::own_spine_index;

    #[test]
    fn toc_fragment_children_do_not_duplicate_parent_spine_marks() {
        assert_eq!(own_spine_index(Some(0), None), Some(0));
        assert_eq!(own_spine_index(Some(0), Some(0)), None);
        assert_eq!(own_spine_index(Some(1), Some(0)), Some(1));
        assert_eq!(own_spine_index(None, Some(0)), None);
    }
}
