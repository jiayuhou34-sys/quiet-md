use gpui::{App, Window};
use quiet_reader::TextAnchor;
use std::rc::Rc;

pub use quiet_reader::ReaderChromeMode;

pub const TWO_COLUMN_MIN_WIDTH: f32 = 1100.;
pub const CENTER_DIVIDER_WIDTH: f32 = 1.;
pub const NOTE_BADGE_SAFE_MARGIN: f32 = 36.;
pub const SCROLL_MAX_CONTENT_WIDTH: f32 = 1280.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollLayout {
    pub pad_x: f32,
    pub content_width: f32,
    pub image_max_height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PagedLayout {
    pub columns: usize,
    pub column_width: f32,
    pub divider_width: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    pub text_width: f32,
    pub page_height: f32,
    pub image_max_height: f32,
}

impl Default for PagedLayout {
    fn default() -> Self { paged_layout(800., 600., 1) }
}

pub fn scroll_layout(viewport_w: f32, viewport_h: f32) -> ScrollLayout {
    let vw = viewport_w.max(240.);
    let vh = viewport_h.max(240.);
    let pad_x = (vw * 0.06).clamp(NOTE_BADGE_SAFE_MARGIN, 96.);
    let content_width = (vw - 2. * pad_x).clamp(160., SCROLL_MAX_CONTENT_WIDTH);
    let image_max_height = (vh * 0.65).clamp(220., 760.);
    ScrollLayout { pad_x, content_width, image_max_height }
}

pub fn desired_paged_columns(viewport_w: f32) -> usize {
    if viewport_w >= TWO_COLUMN_MIN_WIDTH { 2 } else { 1 }
}

pub fn resolve_paged_columns(viewport_w: f32, two_col_page_count: usize) -> usize {
    if desired_paged_columns(viewport_w) == 2 && two_col_page_count >= 2 { 2 } else { 1 }
}

pub fn paged_layout(viewport_w: f32, viewport_h: f32, columns: usize) -> PagedLayout {
    let vw = viewport_w.max(240.);
    let vh = viewport_h.max(200.);
    let columns = if columns >= 2 && vw >= TWO_COLUMN_MIN_WIDTH { 2 } else { 1 };
    let divider_width = if columns == 2 { CENTER_DIVIDER_WIDTH } else { 0. };
    let column_width = (vw - divider_width) / columns as f32;
    let pad_x = if columns == 2 {
        (column_width * 0.07).clamp(NOTE_BADGE_SAFE_MARGIN, 72.)
    } else {
        (column_width * 0.06).clamp(NOTE_BADGE_SAFE_MARGIN, 88.)
    };
    let pad_y = (vh * 0.035).clamp(20., 36.);
    let text_width = (column_width - 2. * pad_x).max(160.);
    let page_height = (vh - 2. * pad_y).max(80.);
    let image_max_height = (text_width * 0.66).min(page_height * 0.65).clamp(140., 680.).min(page_height);
    PagedLayout { columns, column_width, divider_width, pad_x, pad_y, text_width, page_height, image_max_height }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SafeAreaInsets { pub top: f32, pub right: f32, pub bottom: f32, pub left: f32 }

impl SafeAreaInsets {
    pub fn of(window: &Window) -> Self {
        let e = window.insets().effective();
        Self { top: e.top.into(), right: e.right.into(), bottom: e.bottom.into(), left: e.left.into() }
    }

    pub fn horizontal(self) -> f32 { self.left + self.right }
}

pub fn chrome_mode(window: &Window) -> ReaderChromeMode {
    if crate::theme::compact(window.viewport_size().width.into()) { ReaderChromeMode::Compact } else { ReaderChromeMode::Desktop }
}

/// Installed by a mobile host; the desktop mouse path uses the same semantic anchor.
pub type TouchSelectionHook = Rc<dyn Fn(TextAnchor, &mut Window, &mut App)>;

#[derive(Default)]
pub struct CompactSlots {
    pub touch_selection: Option<TouchSelectionHook>,
    pub safe_area: SafeAreaInsets,
}

impl CompactSlots {
    pub fn sync(&mut self, window: &Window) -> ReaderChromeMode {
        self.safe_area = SafeAreaInsets::of(window);
        chrome_mode(window)
    }

    pub fn select_from_touch(&self, anchor: TextAnchor, window: &mut Window, cx: &mut App) -> bool {
        let Some(hook) = &self.touch_selection else { return false };
        hook(anchor, window, cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_layout_scales_responsively_and_keeps_note_badge_safe_margin() {
        let narrow = scroll_layout(520., 700.);
        assert!(narrow.pad_x >= NOTE_BADGE_SAFE_MARGIN);
        assert!((narrow.content_width - (520. - 2. * narrow.pad_x)).abs() < 0.01);

        let mid = scroll_layout(980., 760.);
        assert!(mid.pad_x >= NOTE_BADGE_SAFE_MARGIN && mid.pad_x <= 96.);
        assert!((mid.content_width - (980. - 2. * mid.pad_x)).abs() < 0.01);

        let wide = scroll_layout(1200., 820.);
        assert!((wide.pad_x - 72.).abs() < 0.01);
        assert!((wide.content_width - 1056.).abs() < 0.01);

        let ultrawide = scroll_layout(2200., 1200.);
        assert!((ultrawide.pad_x - 96.).abs() < 0.01);
        assert_eq!(ultrawide.content_width, SCROLL_MAX_CONTENT_WIDTH);
    }

    #[test]
    fn paged_layout_uses_full_single_column_below_threshold_and_for_single_page_chapters() {
        assert_eq!(desired_paged_columns(1099.9), 1);
        assert_eq!(desired_paged_columns(1100.0), 2);
        assert_eq!(resolve_paged_columns(1440., 1), 1);
        assert_eq!(resolve_paged_columns(1440., 0), 1);
        assert_eq!(resolve_paged_columns(1440., 2), 2);
        assert_eq!(resolve_paged_columns(900., 5), 1);

        let single = paged_layout(900., 720., 1);
        assert_eq!(single.columns, 1);
        assert_eq!(single.divider_width, 0.);
        assert!((single.column_width - 900.).abs() < 0.01);
        assert!(single.pad_x >= NOTE_BADGE_SAFE_MARGIN);
        assert!((single.text_width - (900. - 2. * single.pad_x)).abs() < 0.01);
        assert!((single.page_height - (720. - 2. * single.pad_y)).abs() < 0.01);

        // Single-page chapter on a wide viewport expands to full single-column width, not half screen.
        let wide_single = paged_layout(1400., 840., resolve_paged_columns(1400., 1));
        assert_eq!(wide_single.columns, 1);
        assert!((wide_single.column_width - 1400.).abs() < 0.01);
        assert!(wide_single.text_width > 1200.);
    }

    #[test]
    fn paged_layout_splits_symmetrically_in_two_column_mode_with_safe_margins() {
        let dual = paged_layout(1200., 812., 2);
        assert_eq!(dual.columns, 2);
        assert_eq!(dual.divider_width, CENTER_DIVIDER_WIDTH);
        assert!((dual.column_width * 2. + dual.divider_width - 1200.).abs() < 0.01);
        assert!(dual.pad_x >= NOTE_BADGE_SAFE_MARGIN);
        assert!((dual.text_width - (dual.column_width - 2. * dual.pad_x)).abs() < 0.01);
        assert!(dual.image_max_height <= dual.page_height);

        // Below threshold forces single column even if caller requests 2.
        let forced = paged_layout(950., 700., 2);
        assert_eq!(forced.columns, 1);
        assert_eq!(forced.divider_width, 0.);
    }
}
