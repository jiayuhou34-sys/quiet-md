use crate::design::{Button, ButtonSize, color};
use crate::reader::selection::TextPosition;
use crate::reader::viewport::{highlight_ink, anchor_bounds, HitMap};
use gpui::*;
use quiet_reader::{Annotation, HighlightColor, TextAnchor};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChapterMarks { pub highlights: usize, pub notes: usize }

pub fn chapter_counts(annotations: &[Annotation]) -> BTreeMap<usize, ChapterMarks> {
    let mut out: BTreeMap<usize, ChapterMarks> = BTreeMap::new();
    for ann in annotations.iter().filter(|a| !a.deleted) {
        let counts = out.entry(ann.spine_order).or_default();
        counts.highlights += 1;
        counts.notes += usize::from(ann.has_note());
    }
    out
}

pub fn at_position(annotations: &[Annotation], chapter: &str, position: TextPosition) -> Vec<String> {
    let mut anns: Vec<_> = annotations.iter().filter(|a| {
        if a.deleted || a.anchor.spine_href != chapter { return false }
        let start = (a.anchor.start_block, a.anchor.start_utf8);
        let end = (a.anchor.end_block, a.anchor.end_utf8);
        (position.block, position.utf8) >= start && (position.block, position.utf8) <= end
    }).collect();
    anns.sort_by(|a, b| a.cmp_position(b));
    anns.into_iter().map(|a| a.id.clone()).collect()
}

pub fn overlapping(annotations: &[Annotation], anchor: &TextAnchor) -> Vec<String> {
    let mut anns: Vec<_> = annotations.iter().filter(|a| !a.deleted && a.anchor.overlaps(anchor)).collect();
    anns.sort_by(|a, b| a.cmp_position(b));
    anns.into_iter().map(|a| a.id.clone()).collect()
}

pub fn annotation_anchor(annotations: &[Annotation], id: &str) -> Option<TextAnchor> {
    annotations.iter().find(|a| a.id == id && !a.deleted).map(|a| a.anchor.clone())
}

/// The box of the annotation being shown (`current`), else of the first of `ids` that is drawn.
pub fn bounds_for_annotations(annotations: &[Annotation], ids: &[String], current: Option<&str>, hits: &HitMap) -> Option<Bounds<Pixels>> {
    let of = |id: &str| annotation_anchor(annotations, id).and_then(|a| anchor_bounds(hits, &a));
    current.and_then(of).or_else(|| ids.iter().find_map(|id| of(id)))
}

pub fn note_badge(ids: Vec<String>, color: HighlightColor, on_click: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
    let count = ids.len();
    let tip = crate::settings::tr("查看批注", "View annotation");
    let mut btn = Button::ghost(format!("reader-note-{}", ids.join("-"))).sized(ButtonSize::Xs)
        .child(div().size(px(8.)).rounded_full().bg(highlight_ink(color)));
    if count > 1 { btn = btn.label(count.to_string()); }
    crate::ui::TipExt::tip(btn.on_click(move |_, window, cx| on_click(window, cx)), tip, None).into_any_element()
}

/// A highlight colour to pick: its ink as an 18pt dot in a 26pt circle, the picked one in a 2pt
/// `ring` round it with a 2pt gap. Fills all the way down, not a border on the dot: GPUI draws a
/// hairline round a small corner coarsely, which showed as jaggies round the old swatches.
pub fn color_dot(id: impl Into<ElementId>, hue: HighlightColor, picked: bool, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Stateful<Div> {
    div().id(id).flex_none().size(px(26.)).rounded_full().flex().items_center().justify_center().cursor_default()
        .bg(if picked { color::ring() } else { transparent_black() })
        .child(div().size(px(22.)).rounded_full().flex().items_center().justify_center().bg(color::popover())
            .hover(move |s| s.bg(if picked { color::popover() } else { color::accent() }))
            .child(div().size(px(18.)).rounded_full().bg(highlight_ink(hue))))
        .on_click(on_click)
}
