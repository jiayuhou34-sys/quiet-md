use gpui::{App, Window};
use quiet_reader::TextAnchor;
use std::rc::Rc;

pub use quiet_reader::ReaderChromeMode;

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
