use crate::reader::progress::ProgressTick;
use gpui::{prelude::FluentBuilder, *};

pub fn track(ticks: Vec<ProgressTick>, vertical: bool, on_open: impl Fn(String, &mut Window, &mut App) + Clone + 'static) -> Div {
    let mut rail = div().relative().flex_none().bg(crate::design::color::muted())
        .when(vertical, |d| d.w(px(4.)).h_full())
        .when(!vertical, |d| d.h(px(4.)).w_full());
    for tick in ticks {
        let color = crate::reader::viewport::highlight_ink(tick.color);
        let preview = tick.preview.clone();
        let open = on_open.clone();
        let mark = div().id(format!("reader-progress-tick-{}", tick.ann_id)).absolute().rounded_full().bg(color).cursor_default()
            .when(vertical, |d| d.top(relative(tick.fraction)).left_0().w(px(4.)).h(px(if tick.has_note { 12. } else { 7. })))
            .when(!vertical, |d| d.left(relative(tick.fraction)).top_0().h(px(4.)).w(px(if tick.has_note { 12. } else { 7. })))
            .on_click(move |_, window, cx| open(tick.ann_id.clone(), window, cx));
        rail = rail.child(crate::ui::TipExt::tip(mark, &preview, None));
    }
    rail
}
