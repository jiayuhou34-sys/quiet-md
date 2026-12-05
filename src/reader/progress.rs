use quiet_reader::{Annotation, HighlightColor, TextAnchor};

#[derive(Clone, Debug, PartialEq)]
pub struct ProgressTick {
    pub ann_id: String,
    pub fraction: f32,
    pub color: HighlightColor,
    pub preview: String,
    pub has_note: bool,
}

pub fn chapter_tick_position(anchor: &TextAnchor, block_count: usize) -> f32 {
    if block_count == 0 { return 0. }
    (anchor.start_block as f32 / block_count as f32).clamp(0., 1.)
}

pub fn book_tick_position(annotation: &Annotation, spine_count: usize, block_count: usize) -> f32 {
    if spine_count == 0 { return 0. }
    if annotation.spine_order >= spine_count { return 1. }
    ((annotation.spine_order as f32 + chapter_tick_position(&annotation.anchor, block_count)) / spine_count as f32).clamp(0., 1.)
}

pub fn progress_ticks(annotations: &[Annotation], spine_count: usize, chapter_blocks: &[usize]) -> Vec<ProgressTick> {
    let mut ticks: Vec<_> = annotations.iter().filter(|a| !a.deleted).map(|a| ProgressTick {
        ann_id: a.id.clone(),
        fraction: book_tick_position(a, spine_count, chapter_blocks.get(a.spine_order).copied().unwrap_or(0)),
        color: a.color,
        preview: a.quote.clone(),
        has_note: a.has_note(),
    }).collect();
    ticks.sort_by(|a, b| a.fraction.total_cmp(&b.fraction).then_with(|| a.ann_id.cmp(&b.ann_id)));
    ticks
}

pub fn chapter_ticks(annotations: &[Annotation], chapter: &str, block_count: usize) -> Vec<ProgressTick> {
    let mut ticks: Vec<_> = annotations.iter().filter(|a| !a.deleted && a.anchor.spine_href == chapter).map(|a| ProgressTick {
        ann_id: a.id.clone(),
        fraction: chapter_tick_position(&a.anchor, block_count),
        color: a.color,
        preview: a.quote.clone(),
        has_note: a.has_note(),
    }).collect();
    ticks.sort_by(|a, b| a.fraction.total_cmp(&b.fraction).then_with(|| a.ann_id.cmp(&b.ann_id)));
    ticks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ann(id: &str, spine: usize, block: usize, deleted: bool) -> Annotation {
        Annotation {
            id: id.into(),
            anchor: TextAnchor { start_block: block, start_utf8: 2, end_block: block, end_utf8: 4, ..Default::default() },
            spine_order: spine,
            book_id: Default::default(),
            chapter_title: String::new(),
            color: HighlightColor::Blue,
            quote: format!("quote {id}"),
            note: String::new(),
            tags: vec![],
            created_at: 0,
            updated_at: 0,
            note_updated_at: 0,
            deleted,
        }
    }

    #[test]
    fn chapter_and_book_positions_are_clamped() {
        let a = ann("a", 1, 2, false);
        assert_eq!(chapter_tick_position(&a.anchor, 8), 0.25);
        assert_eq!(book_tick_position(&a, 4, 8), 0.3125);
        assert_eq!(chapter_tick_position(&a.anchor, 0), 0.);
        let last = ann("last", 9, 0, false);
        assert_eq!(book_tick_position(&last, 4, 8), 1.);
    }

    #[test]
    fn ticks_skip_deleted_entries_and_keep_reading_order() {
        let ticks = progress_ticks(&[ann("b", 1, 0, false), ann("gone", 0, 4, true), ann("a", 0, 1, false)], 2, &[8, 8]);
        assert_eq!(ticks.iter().map(|t| t.ann_id.as_str()).collect::<Vec<_>>(), vec!["a", "b"]);
        assert_eq!(ticks[0].fraction, 0.0625);
        assert_eq!(ticks[1].fraction, 0.5);
        assert_eq!(ticks[0].preview, "quote a");
    }
}
