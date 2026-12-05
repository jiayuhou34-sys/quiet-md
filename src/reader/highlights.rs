use crate::design::{Button, ButtonSize};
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

pub fn bounds_for_annotations(annotations: &[Annotation], ids: &[String], hits: &HitMap) -> Option<Bounds<Pixels>> {
    ids.iter().find_map(|id| annotation_anchor(annotations, id).and_then(|a| anchor_bounds(hits, &a)))
}

pub(crate) fn has_non_zero_bounds(bounds: Option<Bounds<Pixels>>) -> bool {
    bounds.is_some_and(|b| b.size.width > px(0.) || b.size.height > px(0.))
}

pub fn note_badge(ids: Vec<String>, color: HighlightColor, on_click: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
    let count = ids.len();
    let tip = crate::settings::tr("查看批注", "View annotation");
    let mut btn = Button::ghost(format!("reader-note-{}", ids.join("-"))).sized(ButtonSize::Xs)
        .child(div().size(px(8.)).rounded_full().bg(highlight_ink(color)));
    if count > 1 { btn = btn.label(count.to_string()); }
    crate::ui::TipExt::tip(btn.on_click(move |_, window, cx| on_click(window, cx)), tip, None).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::has_non_zero_bounds;
    use gpui::{Bounds, point, px, size};

    #[test]
    fn non_zero_bounds_rejects_missing_and_empty_rects() {
        assert!(!has_non_zero_bounds(None));
        assert!(!has_non_zero_bounds(Some(Bounds::default())));
        assert!(has_non_zero_bounds(Some(Bounds { origin: point(px(10.), px(20.)), size: size(px(12.), px(0.)) })));
        assert!(has_non_zero_bounds(Some(Bounds { origin: point(px(10.), px(20.)), size: size(px(0.), px(18.)) })));
    }
}
