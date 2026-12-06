use crate::design::{Button, ButtonSize, ButtonVariant, Popover, Textarea, color};
use crate::reader::highlights::color_dot;
use crate::reader::{ReaderView, SafeAreaInsets};
use gpui::{prelude::FluentBuilder, *};
use quiet_reader::{HighlightColor, ReaderChromeMode};
use std::time::Duration;
use web_time::Instant;

pub const POPOVER_WIDTH: f32 = 420.;
pub const POPOVER_MAX_HEIGHT: f32 = 460.;
/// Between the popover and the text it hangs off, and between it and the window's edges.
const POPOVER_GAP: f32 = 8.;
const POPOVER_MARGIN: f32 = 8.;
/// How long the popover waits for the text it annotates to be laid out before it shows itself at
/// the top of the page instead (a click on the progress track opens it before its page is drawn).
pub const POPOVER_SETTLE: Duration = Duration::from_millis(120);

#[derive(Clone)]
pub struct AnnotationPopoverState {
    pub ids: Vec<String>,
    pub selected: usize,
    pub anchor: Bounds<Pixels>,
    /// `anchor` is the text's own box; until it is, the popover waits (`POPOVER_SETTLE`).
    pub resolved: bool,
    pub opened_at: Instant,
    pub expanded_quote: bool,
    pub confirm_delete: bool,
}

impl AnnotationPopoverState {
    pub fn current_id(&self) -> Option<&str> { self.ids.get(self.selected).map(String::as_str) }
    pub fn cycle(&mut self, delta: isize) {
        if self.ids.is_empty() { return }
        self.selected = (self.selected as isize + delta).rem_euclid(self.ids.len() as isize) as usize;
        self.confirm_delete = false;
    }
}

pub fn annotation_popover(reader: &ReaderView, state: &AnnotationPopoverState, mode: ReaderChromeMode, safe: SafeAreaInsets, window: &Window, cx: &mut Context<ReaderView>) -> AnyElement {
    let Some(id) = state.current_id().map(str::to_string) else { return div().into_any_element() };
    let Some(annotation) = reader.annotation(&id) else { return div().into_any_element() };
    let mut top = div().flex_none().flex().items_center().gap(px(4.));
    for color in HighlightColor::ALL {
        let id = id.clone();
        top = top.child(color_dot(format!("reader-popover-color-{}", color.as_str()), color, annotation.color == color,
            cx.listener(move |reader, _, _, cx| reader.set_annotation_color(&id, color, cx))));
    }
    if state.ids.len() > 1 {
        top = top.child(div().ml(px(4.)).flex().items_center().gap(px(2.))
            .child(Button::ghost("reader-annotation-prev").sized(ButtonSize::Xs).icon("chevron-left").on_click(cx.listener(|reader, _, _, cx| reader.cycle_annotation(-1, cx))))
            .child(div().text_size(px(crate::design::G.text_xs)).text_color(color::muted_foreground()).child(format!("{} / {}", state.selected + 1, state.ids.len())))
            .child(Button::ghost("reader-annotation-next").sized(ButtonSize::Xs).icon("chevron-right").on_click(cx.listener(|reader, _, _, cx| reader.cycle_annotation(1, cx)))));
    }
    top = top.child(div().flex_1());
    let open_id = id.clone();
    top = top.child(Button::ghost("reader-open-note").sized(ButtonSize::Xs).icon("doc").on_click(cx.listener(move |reader, _, _, cx| reader.open_annotation_note(&open_id, cx))));
    let copy_id = id.clone();
    top = top.child(Button::ghost("reader-copy-quote").sized(ButtonSize::Xs).icon("copy").on_click(cx.listener(move |reader, _, _, cx| reader.copy_annotation(&copy_id, cx))));
    let delete_id = id.clone();
    top = top.child(Button::ghost("reader-delete-annotation").sized(ButtonSize::Xs).icon("bin")
        .when(state.confirm_delete, |b| b.variant(ButtonVariant::Destructive))
        .on_click(cx.listener(move |reader, _, _, cx| reader.request_delete_annotation(&delete_id, cx))));

    let quote = annotation.quote.clone();
    let quote_box = div().id("reader-quote-toggle").w_full().flex_none().cursor_default().text_color(color::muted_foreground()).text_size(px(crate::design::G.text)).line_height(px(crate::design::text::SM_LINE))
        .when(!state.expanded_quote, |d| d.line_clamp(2).overflow_hidden())
        .on_click(cx.listener(|reader, _, _, cx| {
            if let Some(popover) = &mut reader.popover { popover.expanded_quote = !popover.expanded_quote; }
            cx.notify();
        })).child(quote);
    let input = reader.note_input.clone();
    let editor = input.map(|field| {
        let focused = field.read(cx).is_focused(window);
        Textarea::new("reader-annotation-input").focused(focused).min_h(px(160.)).child(field).into_any_element()
    });
    let mut panel = Popover::new("reader-annotation-popover").padded().fit(POPOVER_MAX_HEIGHT).w(px(POPOVER_WIDTH))
        .on_mouse_down_out(cx.listener(|reader, _, _, cx| reader.close_popover(cx)))
        .on_key_down(cx.listener(|reader, ev: &KeyDownEvent, _, cx| if ev.keystroke.key == "escape" { reader.close_popover(cx); cx.stop_propagation(); }))
        .child(top)
        .child(quote_box)
        .children(editor);
    if state.confirm_delete {
        panel = panel.child(div().text_size(px(crate::design::G.text_xs)).text_color(color::destructive()).child(crate::settings::tr("再点一次删除这条批注", "Click again to delete this annotation")));
    }
    match mode {
        ReaderChromeMode::Compact => deferred(div().absolute().inset_0().flex().flex_col().justify_end().pl(px(safe.left)).pr(px(safe.right)).pb(px(safe.bottom))
            .child(div().w_full().max_h(relative(0.55)).child(panel.w_full().max_h(relative(1.)).rounded_t(px(crate::design::R + 4.)))))
            .with_priority(4).into_any_element(),
        ReaderChromeMode::Desktop => {
            // the text may not be laid out yet: wait for it rather than flash in the window's corner
            if !state.resolved && state.opened_at.elapsed() < POPOVER_SETTLE { return div().into_any_element() }
            let target = if state.resolved { state.anchor } else { reader.popover_fallback_anchor(window) };
            // under the text, over it when there is no room; GPUI measures the panel, so the gap to
            // the text is the same either way (the old placement assumed its greatest height)
            deferred(anchored().attach(target, Anchor::BottomCenter).anchor(Anchor::TopCenter).offset(point(px(0.), px(POPOVER_GAP)))
                .snap_to_window_with_margin(px(POPOVER_MARGIN)).child(panel)).with_priority(4).into_any_element()
        }
    }
}
