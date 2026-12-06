use crate::reader::layout::PagedLayout;
use crate::reader::paged::PageSlice;
use crate::reader::paged_view::MeasuredBlock;
use quiet_reader::BookChapter;
use std::f32::consts::PI;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use web_time::Instant;

/// A page turn, from the sheet's first lift to its lying flat on the other side.
pub const PAGE_TURN_DURATION: Duration = Duration::from_millis(420);
/// A turn that the next one interrupts lands within this long, so the next can start without a jump.
const SETTLE_DURATION: Duration = Duration::from_millis(120);
/// The widest the curl gets on a page 600 pixels wide; it scales with the page.
const MAX_RADIUS: f32 = 46.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageTurnDirection {
    Forward,
    Backward,
}

/// A sheet in mid-turn, in the turning page's own coordinates: `0` is the page's left edge and
/// `page_width` its right edge. A forward turn lifts the right-hand page at its free edge and
/// carries it left over its spine; a backward turn lifts the left-hand page and carries it right.
#[derive(Clone, Debug, PartialEq)]
pub struct PageTurnFrame {
    pub direction: PageTurnDirection,
    /// Time through the turn, 0..1.
    pub progress: f32,
    /// `progress` put through the turn's easing, 0..1.
    pub eased: f32,
    /// Where the paper leaves the page and starts to curl.
    pub fold: f32,
    /// The radius of the cylinder the lifted paper is wrapped around.
    pub radius: f32,
    /// The curl: the paper wrapped over the cylinder, from the side the flap comes down on to the fold.
    pub band: Range<f32>,
    /// The part of the sheet that has come down flat on the other side of the curl.
    pub flap: Range<f32>,
    /// How far the sheet is off the page, 0..1. The shading scales with it, so a turn starts and lands flat.
    pub lift: f32,
}

/// CSS `cubic-bezier(x1, y1, x2, y2)`: `t` is time, the result the eased value.
pub fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    if t <= 0. { return 0. }
    if t >= 1. { return 1. }
    let at = |s: f32, a: f32, b: f32| {
        let inv = 1. - s;
        3. * inv * inv * s * a + 3. * inv * s * s * b + s * s * s
    };
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..24 {
        let s = (lo + hi) / 2.;
        if at(s, x1, x2) < t { lo = s } else { hi = s }
    }
    at((lo + hi) / 2., y1, y2)
}

/// The turn's easing: the page lifts gently, sweeps quickly, and settles softly.
pub fn ease(t: f32) -> f32 { cubic_bezier(0.33, 0., 0.15, 1., t) }

/// Where the sheet is `progress` of the way through a turn of a page `page_width` wide, with
/// `gutter` between it and the page it lands on.
pub fn compute_frame(direction: PageTurnDirection, progress: f32, page_width: f32, gutter: f32) -> PageTurnFrame {
    let progress = progress.clamp(0., 1.);
    let eased = ease(progress);
    let width = page_width.max(1.);
    let gutter = gutter.max(0.);
    // The fold runs from the page's free edge to just past its spine, so the turned sheet lands
    // on the facing page without covering the gutter between the two.
    let lifted = (width + gutter) * eased;
    let fold = match direction {
        PageTurnDirection::Forward => width - lifted,
        PageTurnDirection::Backward => lifted,
    };
    // The curl is a cylinder. It cannot wrap more paper than has been lifted, and it flattens as
    // the sheet comes down, so a turn starts and ends as a flat page.
    let curl = (PI * eased).sin().max(0.);
    let widest = (MAX_RADIUS * width / 600.).clamp(28., 64.);
    let radius = (widest * curl.powf(0.7)).min(lifted / PI);
    let flat = (lifted - PI * radius).max(0.);
    let (band, flap) = match direction {
        PageTurnDirection::Forward => (fold - 2. * radius..fold, fold - 2. * radius - flat..fold - 2. * radius),
        PageTurnDirection::Backward => (fold..fold + 2. * radius, fold + 2. * radius..fold + 2. * radius + flat),
    };
    PageTurnFrame { direction, progress, eased, fold, radius, band, flap, lift: curl }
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
    /// Progress at `started_at` and how fast it has run since; a hurried turn starts part-way.
    origin: f32,
    rate: f32,
    outgoing: Rc<T>,
}

impl<T> ActiveTurn<T> {
    fn begin(direction: PageTurnDirection, outgoing: T, now: Instant, duration: Duration) -> Self {
        Self { direction, started_at: now, origin: 0., rate: 1. / duration.as_secs_f32().max(1e-3), outgoing: Rc::new(outgoing) }
    }

    fn progress_at(&self, now: Instant) -> f32 {
        self.origin + self.rate * now.saturating_duration_since(self.started_at).as_secs_f32()
    }
}

pub struct PageTurnController<T = OutgoingSpread> {
    active: Option<ActiveTurn<T>>,
    queued: Option<(PageTurnDirection, T)>,
}

impl<T> Default for PageTurnController<T> {
    fn default() -> Self { Self { active: None, queued: None } }
}

impl<T> PageTurnController<T> {
    /// Turn the page. A turn already in flight is hurried to its end and this one follows it, so
    /// no page jumps to where it is going; a turn still waiting is replaced by this one.
    pub fn start(&mut self, direction: PageTurnDirection, outgoing: T, now: Instant) {
        if let Some(active) = &mut self.active {
            let progress = active.progress_at(now);
            if progress < 1. {
                active.origin = progress;
                active.started_at = now;
                active.rate = (1. - progress) / SETTLE_DURATION.as_secs_f32().max(1e-3);
                self.queued = Some((direction, outgoing));
                return;
            }
        }
        // Nothing is in flight, or what was has already landed: this turn starts now, and a turn
        // still waiting behind a landed one is dropped.
        self.queued = None;
        self.active = Some(ActiveTurn::begin(direction, outgoing, now, PAGE_TURN_DURATION));
    }

    pub fn cancel(&mut self) {
        self.active = None;
        self.queued = None;
    }

    #[cfg(test)]
    pub fn is_active(&self) -> bool { self.active.is_some() || self.queued.is_some() }

    /// The turn on show, if any: the spread it is leaving, which way it goes, and how far it has run.
    pub fn sample(&mut self, now: Instant, reduce_motion: bool) -> Option<(Rc<T>, PageTurnDirection, f32)> {
        if reduce_motion {
            self.cancel();
            return None;
        }
        loop {
            let progress = self.active.as_ref()?.progress_at(now);
            if progress < 1. {
                let active = self.active.as_ref()?;
                return Some((active.outgoing.clone(), active.direction, progress));
            }
            // The sheet in flight has landed: the one waiting behind it starts from here.
            self.active = None;
            let (direction, outgoing) = self.queued.take()?;
            self.active = Some(ActiveTurn::begin(direction, outgoing, now, PAGE_TURN_DURATION));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: f32 = 600.;

    #[test]
    fn a_turn_starts_and_lands_as_a_flat_page() {
        for direction in [PageTurnDirection::Forward, PageTurnDirection::Backward] {
            let start = compute_frame(direction, 0., WIDTH, 1.);
            assert!((start.fold - match direction { PageTurnDirection::Forward => WIDTH, PageTurnDirection::Backward => 0. }).abs() < 1e-3);
            assert_eq!(start.radius, 0.);
            assert_eq!(start.band.start, start.band.end);
            assert_eq!(start.flap.start, start.flap.end);
            assert_eq!(start.lift, 0.);

            // Landed, the sheet lies on the facing page at that page's full width, clear of the gutter.
            let end = compute_frame(direction, 1., WIDTH, 1.);
            assert!(end.radius < 0.01);
            assert!(end.lift < 0.01);
            assert!((end.band.end - end.band.start) < 0.01);
            let (from, to) = match direction {
                PageTurnDirection::Forward => (-(WIDTH + 2.), -1.),
                PageTurnDirection::Backward => (WIDTH + 1., 2. * WIDTH + 2.),
            };
            assert!((end.flap.start - from).abs() < 0.05, "{:?} {}", direction, end.flap.start);
            assert!((end.flap.end - to).abs() < 0.05, "{:?} {}", direction, end.flap.end);
        }
    }

    #[test]
    fn the_curl_wraps_the_paper_that_has_been_lifted_and_no_more() {
        for step in 1..40 {
            let frame = compute_frame(PageTurnDirection::Forward, step as f32 / 40., WIDTH, 0.);
            let lifted = WIDTH - frame.fold;
            assert!(((frame.band.end - frame.band.start) - 2. * frame.radius).abs() < 1e-3);
            assert!(((frame.flap.end - frame.flap.start) - (lifted - PI * frame.radius).max(0.)).abs() < 1e-3);
            assert!(frame.radius <= lifted / PI + 1e-3);
            // The flap comes down on the far side of the curl, which ends at the fold.
            assert!(frame.flap.end <= frame.band.start + 1e-3);
            assert!((frame.band.end - frame.fold).abs() < 1e-3);
            assert!(frame.flap.start >= -WIDTH - 1e-3);
        }
    }

    #[test]
    fn a_backward_turn_mirrors_a_forward_one() {
        for step in 0..=20 {
            let progress = step as f32 / 20.;
            let f = compute_frame(PageTurnDirection::Forward, progress, WIDTH, 2.);
            let b = compute_frame(PageTurnDirection::Backward, progress, WIDTH, 2.);
            assert!((f.eased - b.eased).abs() < 1e-6);
            assert!((b.fold - (WIDTH - f.fold)).abs() < 1e-3);
            assert!((b.radius - f.radius).abs() < 1e-3);
            assert!((b.lift - f.lift).abs() < 1e-6);
            assert!((b.band.start - (WIDTH - f.band.end)).abs() < 1e-3);
            assert!((b.band.end - (WIDTH - f.band.start)).abs() < 1e-3);
            assert!((b.flap.start - (WIDTH - f.flap.end)).abs() < 1e-3);
            assert!((b.flap.end - (WIDTH - f.flap.start)).abs() < 1e-3);
        }
    }

    #[test]
    fn the_easing_lifts_gently_sweeps_and_settles_without_a_jump() {
        assert_eq!(ease(0.), 0.);
        assert!((ease(1.) - 1.).abs() < 1e-4);
        let mut last = 0.;
        for step in 1..=240 {
            let value = ease(step as f32 / 240.);
            assert!(value >= last, "easing must not run backwards at {step}");
            assert!(value - last < 0.02, "no jump between neighbouring frames at {step}");
            last = value;
        }
        // Slow at both ends, so the page neither snaps off nor slams down.
        assert!(ease(0.05) < 0.03);
        assert!(1. - ease(0.95) < 0.03);
    }

    #[test]
    fn a_turn_behind_another_waits_for_it_to_land() {
        let mut ctrl = PageTurnController::default();
        let t0 = Instant::now();
        ctrl.start(PageTurnDirection::Forward, "page-1", t0);
        assert!(ctrl.is_active());

        // A second turn mid-flight hurries the first and waits behind it.
        let t1 = t0 + Duration::from_millis(100);
        ctrl.start(PageTurnDirection::Forward, "page-2", t1);
        let (payload, direction, progress) = ctrl.sample(t1 + Duration::from_millis(10), false).expect("the first turn is still in flight");
        assert_eq!(*payload, "page-1");
        assert_eq!(direction, PageTurnDirection::Forward);
        // It kept its place and now runs faster: 100ms of 420ms, then 10ms of the hurry.
        assert!(progress > 0.23 && progress < 0.35, "{progress}");

        // Once it lands the waiting turn starts from its first frame, with no gap between them.
        let (payload, _, progress) = ctrl.sample(t1 + SETTLE_DURATION + Duration::from_millis(1), false).expect("the waiting turn has started");
        assert_eq!(*payload, "page-2");
        assert!(progress < 0.05, "{progress}");

        // And when that one lands too nothing is left to draw.
        assert!(ctrl.sample(t1 + SETTLE_DURATION + PAGE_TURN_DURATION + Duration::from_millis(20), false).is_none());
        assert!(!ctrl.is_active());
    }

    #[test]
    fn a_turn_replaces_the_one_still_waiting() {
        let mut ctrl = PageTurnController::default();
        let t0 = Instant::now();
        ctrl.start(PageTurnDirection::Forward, "page-1", t0);
        ctrl.start(PageTurnDirection::Forward, "page-2", t0 + Duration::from_millis(50));
        ctrl.start(PageTurnDirection::Backward, "page-3", t0 + Duration::from_millis(80));

        let (payload, _, _) = ctrl.sample(t0 + Duration::from_millis(90), false).expect("the first turn is still in flight");
        assert_eq!(*payload, "page-1");
        // The middle turn is dropped: the last one asked for follows the first.
        let (payload, direction, _) = ctrl.sample(t0 + Duration::from_millis(80) + SETTLE_DURATION + Duration::from_millis(1), false).expect("the last turn has started");
        assert_eq!(*payload, "page-3");
        assert_eq!(direction, PageTurnDirection::Backward);
    }

    #[test]
    fn controller_respects_reduce_motion_and_cancel() {
        let mut ctrl = PageTurnController::default();
        let t0 = Instant::now();
        ctrl.start(PageTurnDirection::Forward, 1usize, t0);
        assert!(ctrl.sample(t0 + Duration::from_millis(40), true).is_none());
        assert!(!ctrl.is_active());

        ctrl.start(PageTurnDirection::Forward, 2usize, t0);
        ctrl.start(PageTurnDirection::Forward, 3usize, t0 + Duration::from_millis(20));
        ctrl.cancel();
        assert!(!ctrl.is_active());
        assert!(ctrl.sample(t0 + Duration::from_millis(30), false).is_none());
    }
}
