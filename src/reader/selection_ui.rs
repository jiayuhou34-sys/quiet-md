use crate::design::{Button, Swatch, Toolbar};
use crate::reader::selection::{TextPosition, anchor_for_selection};
use crate::reader::{ReaderView, highlight_fill};
use gpui::{prelude::FluentBuilder, *};
use quiet_reader::{BookChapter, HighlightColor, TextAnchor};

#[derive(Default)]
pub struct SelectionController {
    pub start: Option<TextPosition>,
    pub head: Option<TextPosition>,
    pub dragging: bool,
    pub anchor: Option<TextAnchor>,
    pub bar_bounds: Option<Bounds<Pixels>>,
}

impl SelectionController {
    pub fn begin(&mut self, at: TextPosition) {
        self.start = Some(at);
        self.head = Some(at);
        self.dragging = true;
        self.anchor = None;
        self.bar_bounds = None;
    }

    pub fn extend(&mut self, at: TextPosition, chapter: &BookChapter) {
        if !self.dragging { return }
        self.head = Some(at);
        self.anchor = self.start.and_then(|start| anchor_for_selection(chapter, start, at));
    }

    pub fn finish(&mut self, at: TextPosition, chapter: &BookChapter) {
        self.extend(at, chapter);
        self.dragging = false;
    }

    pub fn clear(&mut self) { *self = Self::default(); }
}

pub fn selection_bar(anchor: TextAnchor, bounds: Bounds<Pixels>, window: &Window, cx: &mut Context<ReaderView>) -> AnyElement {
    let mut bar = Toolbar::new("reader-selection-bar");
    for color in HighlightColor::ALL {
        let anchor = anchor.clone();
        bar = bar.child(Swatch::new(format!("reader-selection-color-{}", color.as_str()), highlight_fill(color)).sized(20.)
            .on_click(cx.listener(move |reader, _, window, cx| reader.create_highlight(anchor.clone(), color, String::new(), false, window, cx))));
    }
    let note_anchor = anchor.clone();
    bar = bar.child(Button::ghost("reader-selection-note").sized(crate::design::ButtonSize::Sm).icon("pen-line").label(crate::settings::tr("写批注", "Annotate"))
        .on_click(cx.listener(move |reader, _, window, cx| reader.create_highlight(note_anchor.clone(), HighlightColor::Yellow, String::new(), true, window, cx))));
    bar = bar.child(Button::ghost("reader-selection-copy").sized(crate::design::ButtonSize::Sm).icon("copy").label(crate::settings::tr("复制引用", "Copy Quote"))
        .on_click(cx.listener(move |reader, _, _, cx| reader.copy_anchor(&anchor, cx))));
    let width = 390.;
    let x = (bounds.center().x - px(width / 2.)).clamp(px(8.), (window.viewport_size().width - px(width + 8.)).max(px(8.)));
    let y = (bounds.top() - px(48.)).max(px(8.));
    deferred(anchored().position(point(x, y)).child(bar)).with_priority(3).into_any_element()
}
