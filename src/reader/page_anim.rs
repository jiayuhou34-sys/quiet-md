use crate::reader::layout::PagedLayout;
use crate::reader::paged::PageSlice;
use crate::reader::paged_view::MeasuredBlock;
use quiet_reader::BookChapter;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;
use web_time::Instant;

pub const PAGE_TURN_DURATION: Duration = Duration::from_millis(220);
const OUTGOING_PARALLAX_RATIO: f32 = 0.18;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageTurnDirection {
    Forward,
    Backward,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageTurnFrame {
    pub direction: PageTurnDirection,
    pub progress: f32,
    pub eased: f32,
    pub incoming_x: f32,
    pub outgoing_x: f32,
    pub incoming_opacity: f32,
    pub outgoing_opacity: f32,
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    let inv = 1. - t;
    1. - inv * inv * inv
}

pub fn compute_frame(direction: PageTurnDirection, progress: f32, viewport_width: f32) -> PageTurnFrame {
    let progress = progress.clamp(0., 1.);
    let eased = ease_out_cubic(progress);
    let vw = viewport_width.max(1.);
    let sign = match direction {
        PageTurnDirection::Forward => 1.,
        PageTurnDirection::Backward => -1.,
    };
    let incoming_x = sign * vw * (1. - eased);
    let outgoing_x = -sign * vw * OUTGOING_PARALLAX_RATIO * eased;
    let incoming_opacity = (0.25 + 0.75 * eased).clamp(0., 1.);
    let outgoing_opacity = (1. - progress * 0.85 - eased * 0.15).clamp(0., 1.);
    PageTurnFrame { direction, progress, eased, incoming_x, outgoing_x, incoming_opacity, outgoing_opacity }
}

#[derive(Clone)]
pub struct OutgoingSpread {
    pub chapter: Arc<BookChapter>,
    pub pages: Vec<PageSlice>,
    pub measured: Vec<MeasuredBlock>,
    pub spread: Range<usize>,
    pub layout: PagedLayout,
    pub next_chapter_title: Option<String>,
}

struct ActiveTurn<T> {
    direction: PageTurnDirection,
    started_at: Instant,
    duration: Duration,
    outgoing: T,
}

pub struct PageTurnController<T = OutgoingSpread> {
    active: Option<ActiveTurn<T>>,
}

impl<T> Default for PageTurnController<T> {
    fn default() -> Self { Self { active: None } }
}

impl<T> PageTurnController<T> {
    pub fn start(&mut self, direction: PageTurnDirection, outgoing: T, now: Instant) {
        self.start_with_duration(direction, outgoing, now, PAGE_TURN_DURATION);
    }

    pub fn start_with_duration(&mut self, direction: PageTurnDirection, outgoing: T, now: Instant, duration: Duration) {
        self.active = Some(ActiveTurn { direction, started_at: now, duration: duration.max(Duration::from_millis(1)), outgoing });
    }

    pub fn cancel(&mut self) { self.active = None; }
    #[cfg(test)]
    pub fn is_active(&self) -> bool { self.active.is_some() }

    pub fn sample(&mut self, now: Instant, viewport_width: f32, reduce_motion: bool) -> Option<(&T, PageTurnFrame)> {
        if reduce_motion {
            self.active = None;
            return None;
        }
        let progress = {
            let active = self.active.as_ref()?;
            now.saturating_duration_since(active.started_at).as_secs_f32() / active.duration.as_secs_f32()
        };
        if progress >= 1. {
            self.active = None;
            return None;
        }
        let active = self.active.as_ref()?;
        Some((&active.outgoing, compute_frame(active.direction, progress, viewport_width)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_and_backward_frames_mirror_displacement_and_opacity_at_boundaries() {
        let vw = 1200.;
        let f0 = compute_frame(PageTurnDirection::Forward, 0., vw);
        assert!((f0.incoming_x - vw).abs() < 0.01);
        assert!((f0.outgoing_x - 0.).abs() < 0.01);
        assert!((f0.incoming_opacity - 0.25).abs() < 0.01);
        assert!((f0.outgoing_opacity - 1.0).abs() < 0.01);

        let f5 = compute_frame(PageTurnDirection::Forward, 0.5, vw);
        assert!((f5.eased - 0.875).abs() < 0.001);
        assert!(f5.incoming_x > 0. && f5.incoming_x < vw);
        assert!(f5.outgoing_x < 0.);
        assert!(f5.incoming_opacity > 0.5 && f5.incoming_opacity < 1.0);
        assert!(f5.outgoing_opacity > 0. && f5.outgoing_opacity < 1.0);

        let f1 = compute_frame(PageTurnDirection::Forward, 1.0, vw);
        assert!((f1.incoming_x - 0.).abs() < 0.01);
        assert!((f1.outgoing_x + vw * OUTGOING_PARALLAX_RATIO).abs() < 0.01);
        assert!((f1.incoming_opacity - 1.0).abs() < 0.01);
        assert!((f1.outgoing_opacity - 0.0).abs() < 0.01);

        let b0 = compute_frame(PageTurnDirection::Backward, 0., vw);
        let b5 = compute_frame(PageTurnDirection::Backward, 0.5, vw);
        let b1 = compute_frame(PageTurnDirection::Backward, 1.0, vw);
        assert!((b0.incoming_x + f0.incoming_x).abs() < 0.01);
        assert!((b5.incoming_x + f5.incoming_x).abs() < 0.01);
        assert!((b5.outgoing_x + f5.outgoing_x).abs() < 0.01);
        assert!((b1.outgoing_x + f1.outgoing_x).abs() < 0.01);
        assert!((b5.incoming_opacity - f5.incoming_opacity).abs() < 0.001);
        assert!((b5.outgoing_opacity - f5.outgoing_opacity).abs() < 0.001);
    }

    #[test]
    fn controller_interrupts_rapid_turns_and_clears_when_finished_to_stop_frame_requests() {
        let mut ctrl = PageTurnController::default();
        let t0 = Instant::now();
        ctrl.start(PageTurnDirection::Forward, "page-1", t0);
        assert!(ctrl.is_active());

        let (payload, frame) = ctrl.sample(t0 + Duration::from_millis(110), 1000., false).expect("mid-flight");
        assert_eq!(*payload, "page-1");
        assert!((frame.progress - 0.5).abs() < 0.01);
        assert_eq!(frame.direction, PageTurnDirection::Forward);

        // Rapid consecutive page turn interrupts old animation immediately.
        let t1 = t0 + Duration::from_millis(120);
        ctrl.start(PageTurnDirection::Backward, "page-2", t1);
        let (payload2, frame2) = ctrl.sample(t1 + Duration::from_millis(55), 1000., false).expect("interrupted mid-flight");
        assert_eq!(*payload2, "page-2");
        assert_eq!(frame2.direction, PageTurnDirection::Backward);
        assert!((frame2.progress - 0.25).abs() < 0.01);

        // Once duration elapses, sample returns None and clears active state (no more animation frames).
        assert!(ctrl.sample(t1 + PAGE_TURN_DURATION, 1000., false).is_none());
        assert!(!ctrl.is_active());
        assert!(ctrl.sample(t1 + PAGE_TURN_DURATION + Duration::from_millis(50), 1000., false).is_none());
    }

    #[test]
    fn controller_respects_reduce_motion_and_cancel() {
        let mut ctrl = PageTurnController::default();
        let t0 = Instant::now();
        ctrl.start(PageTurnDirection::Forward, 1usize, t0);
        assert!(ctrl.sample(t0 + Duration::from_millis(40), 1000., true).is_none());
        assert!(!ctrl.is_active());

        ctrl.start(PageTurnDirection::Forward, 2usize, t0);
        ctrl.cancel();
        assert!(!ctrl.is_active());
        assert!(ctrl.sample(t0 + Duration::from_millis(10), 1000., false).is_none());
    }
}
