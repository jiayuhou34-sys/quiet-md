use crate::reader::progress::ProgressTick;
use gpui::{prelude::FluentBuilder, *};

pub(crate) fn tick_element_id(vertical: bool, ann_id: &str) -> String {
    format!("reader-progress-tick-{}-{ann_id}", if vertical { "v" } else { "h" })
}

pub fn track(ticks: Vec<ProgressTick>, vertical: bool, on_open: impl Fn(String, &mut Window, &mut App) + Clone + 'static) -> Div {
    let mut rail = div().relative().flex_none().bg(crate::design::color::muted())
        .when(vertical, |d| d.w(px(4.)).h_full())
        .when(!vertical, |d| d.h(px(4.)).w_full());
    for tick in ticks {
        let color = crate::reader::viewport::highlight_ink(tick.color);
        let preview = tick.preview.clone();
        let open = on_open.clone();
        let mark = div().id(tick_element_id(vertical, &tick.ann_id)).absolute().rounded_full().bg(color).cursor_default()
            .when(vertical, |d| d.top(relative(tick.fraction)).left_0().w(px(4.)).h(px(if tick.has_note { 12. } else { 7. })))
            .when(!vertical, |d| d.left(relative(tick.fraction)).top_0().h(px(4.)).w(px(if tick.has_note { 12. } else { 7. })))
            .on_click(move |_, window, cx| open(tick.ann_id.clone(), window, cx));
        rail = rail.child(crate::ui::TipExt::tip(mark, &preview, None));
    }
    rail
}

#[cfg(test)]
mod tests {
    use super::tick_element_id;

    #[test]
    fn vertical_and_horizontal_ticks_use_distinct_ids() {
        let v = tick_element_id(true, "ann-1");
        let h = tick_element_id(false, "ann-1");
        assert_ne!(v, h);
        assert_eq!(v, "reader-progress-tick-v-ann-1");
        assert_eq!(h, "reader-progress-tick-h-ann-1");
    }
}
