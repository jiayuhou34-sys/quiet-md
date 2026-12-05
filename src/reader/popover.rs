#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LogicalRect { pub x: f32, pub y: f32, pub width: f32, pub height: f32 }

impl LogicalRect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self { Self { x, y, width, height } }
    fn right(self) -> f32 { self.x + self.width }
    fn bottom(self) -> f32 { self.y + self.height }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LogicalSize { pub width: f32, pub height: f32 }

impl LogicalSize { pub const fn new(width: f32, height: f32) -> Self { Self { width, height } } }

pub const POPOVER_GAP: f32 = 8.;
pub const POPOVER_MARGIN: f32 = 8.;

pub fn compute_popover_rect(anchor: LogicalRect, viewport: LogicalRect, wanted: LogicalSize) -> LogicalRect {
    let width = wanted.width.max(0.).min((viewport.width - 2. * POPOVER_MARGIN).max(0.));
    let height = wanted.height.max(0.).min((viewport.height - 2. * POPOVER_MARGIN).max(0.));
    let min_x = viewport.x + POPOVER_MARGIN;
    let max_x = (viewport.right() - POPOVER_MARGIN - width).max(min_x);
    let x = (anchor.x + (anchor.width - width) / 2.).clamp(min_x, max_x);
    let below = anchor.bottom() + POPOVER_GAP;
    let above = anchor.y - POPOVER_GAP - height;
    let min_y = viewport.y + POPOVER_MARGIN;
    let max_y = (viewport.bottom() - POPOVER_MARGIN - height).max(min_y);
    let y = if below + height <= viewport.bottom() - POPOVER_MARGIN {
        below
    } else if above >= min_y {
        above
    } else {
        let below_room = viewport.bottom() - POPOVER_MARGIN - below;
        let above_room = anchor.y - POPOVER_GAP - min_y;
        if below_room >= above_room { below.clamp(min_y, max_y) } else { above.clamp(min_y, max_y) }
    };
    LogicalRect::new(x, y, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewport() -> LogicalRect { LogicalRect::new(0., 0., 800., 600.) }
    fn anchor(y: f32) -> LogicalRect { LogicalRect::new(250., y, 120., 24.) }

    #[test]
    fn prefers_below_and_clamps_horizontal_overflow() {
        let r = compute_popover_rect(anchor(100.), viewport(), LogicalSize::new(340., 380.));
        assert_eq!(r, LogicalRect::new(140., 132., 340., 380.));
        let r = compute_popover_rect(LogicalRect::new(770., 100., 20., 20.), viewport(), LogicalSize::new(340., 200.));
        assert_eq!(r.x, 452.);
        assert_eq!(r.y, 128.);
    }

    #[test]
    fn flips_above_when_below_does_not_fit() {
        let r = compute_popover_rect(anchor(520.), viewport(), LogicalSize::new(340., 380.));
        assert_eq!(r, LogicalRect::new(140., 132., 340., 380.));
    }

    #[test]
    fn tiny_viewports_still_return_a_bounded_rect() {
        let r = compute_popover_rect(LogicalRect::new(0., 0., 20., 20.), LogicalRect::new(0., 0., 200., 120.), LogicalSize::new(340., 380.));
        assert_eq!(r, LogicalRect::new(8., 8., 184., 104.));
    }
}
