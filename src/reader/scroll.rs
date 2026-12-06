use gpui::{ListAlignment, ListOffset, ListState, Pixels, px};
use quiet_reader::{BookChapter, TextAnchor};
use std::time::Duration;
use web_time::Instant;

/// How long a key's scroll takes to slide: 150ms and 0.3ms a pixel, so two lines are over in a
/// blink and a page takes most of a third of a second, kept between `GLIDE_MIN_MS` and
/// `GLIDE_MAX_MS` so a long run (a key held down, presses piling up) never crawls.
const GLIDE_MIN_MS: f32 = 160.;
const GLIDE_MAX_MS: f32 = 520.;

/// The most one frame of a glide moves the list. A held key's presses pile up into far more than a
/// viewport, and the list measures only what is within its viewport plus 600px of overdraw: a step
/// that outran that would land past what it has measured, and the list would jump the rest of the
/// way there in one frame. So the clock is not the only limit on a glide.
const GLIDE_MAX_STEP: f32 = 320.;

fn glide_duration(distance: f32) -> Duration {
    Duration::from_secs_f32((150. + distance.abs() * 0.3).clamp(GLIDE_MIN_MS, GLIDE_MAX_MS) / 1000.)
}

/// The slide itself: out fast, in slow (a cubic ease-out), so the list leaves on the key press and
/// settles without a jolt at the end.
fn glide_ease(t: f32) -> f32 { 1. - (1. - t).powi(3) }

/// A key's scroll in flight: the list slides from `from` to `to` — offsets in the list's own pixels,
/// as `estimated_scroll_metrics` counts them — over `duration`. `at` is the offset the list has been
/// asked for so far, which the next frame's step is measured from (the list only takes steps, so
/// the glide has to remember where it got to). A press that lands mid-glide retargets it from
/// there: what is left of the way plus the new distance, in one run, so held keys and quick presses
/// pile up smoothly instead of restarting.
struct Glide { from: f32, to: f32, at: f32, started: Instant, duration: Duration }

impl Glide {
    fn new(from: f32, to: f32, now: Instant) -> Self {
        Self { from, to, at: from, started: now, duration: glide_duration(to - from) }
    }

    fn retarget(&mut self, distance: f32, now: Instant) {
        let to = self.to + distance;
        *self = Self { from: self.at, to, at: self.at, started: now, duration: glide_duration(to - self.at) };
    }

    /// Where the list should be by `now`, and whether the glide is over.
    fn sample(&self, now: Instant) -> (f32, bool) {
        let t = now.saturating_duration_since(self.started).as_secs_f32() / self.duration.as_secs_f32();
        if t >= 1. { return (self.to, true) }
        (self.from + (self.to - self.from) * glide_ease(t), false)
    }
}

pub struct ScrollViewport {
    pub list: ListState,
    chapter_href: String,
    /// A key's scroll on its way (`glide_by`), stepped a frame at a time by `step`.
    glide: Option<Glide>,
}

impl Default for ScrollViewport {
    fn default() -> Self { Self { list: ListState::new(0, ListAlignment::Top, px(600.)), chapter_href: String::new(), glide: None } }
}

impl ScrollViewport {
    pub fn sync_chapter(&mut self, chapter: &BookChapter) {
        if self.chapter_href == chapter.href { return }
        self.chapter_href = chapter.href.clone();
        self.glide = None;
        self.list.reset(chapter.blocks.len() + 1);
    }

    pub fn top_anchor(&self, chapter: &BookChapter) -> TextAnchor {
        let top = self.list.logical_scroll_top();
        let block = top.item_ix.min(chapter.blocks.len().saturating_sub(1));
        TextAnchor {
            spine_href: chapter.href.clone(),
            start_block: block,
            start_utf8: 0,
            end_block: block,
            end_utf8: 0,
            ..Default::default()
        }
    }

    pub fn go_to(&mut self, anchor: &TextAnchor) {
        self.glide = None;
        self.list.scroll_to(ListOffset { item_ix: anchor.start_block, offset_in_item: px(0.) });
    }

    /// A key's scroll of `lines` lines (32px each), as a glide rather than a jump: `step` moves the
    /// list a frame at a time.
    pub fn glide_lines(&mut self, lines: f32, now: Instant, reduce_motion: bool) { self.glide_by(px(lines * 32.), now, reduce_motion) }

    /// A key's scroll of `pages` viewports, as a glide (`glide_lines`).
    pub fn glide_pages(&mut self, pages: f32, now: Instant, reduce_motion: bool) { self.glide_by(self.list.viewport_bounds().size.height * pages, now, reduce_motion) }

    fn glide_by(&mut self, distance: Pixels, now: Instant, reduce_motion: bool) {
        let distance = f32::from(distance);
        if distance == 0. { return }
        // With reduce motion the list goes at once, as it always did.
        if reduce_motion { self.glide = None; self.list.scroll_by(px(distance)); return }
        // A glide goes as far as the key asked, however much of that the list can follow: at either
        // end it is the list that stops, not the glide, which runs out its clock in place. Judging
        // that by the estimated end would stop a press short wherever the estimate runs short.
        self.glide = Some(match self.glide.take() {
            Some(mut glide) => { glide.retarget(distance, now); glide }
            None => { let here = f32::from(self.list.estimated_scroll_metrics().0); Glide::new(here, here + distance, now) }
        });
    }

    /// Moves the list along its glide for this frame; says whether it is still on its way, in which
    /// case the caller asks for the next frame.
    pub fn step(&mut self, now: Instant) -> bool {
        let Some(glide) = &self.glide else { return false };
        let (goal, done) = glide.sample(now);
        let delta = (goal - glide.at).clamp(-GLIDE_MAX_STEP, GLIDE_MAX_STEP);
        if delta != 0. { self.list.scroll_by(px(delta)); }
        let at = glide.at + delta;
        // Out of time and caught up: the list is where the key asked it to be.
        if done && (goal - at).abs() < 0.5 { self.glide = None; return false }
        if let Some(glide) = &mut self.glide { glide.at = at; }
        true
    }

    /// Drops the glide where it is: the wheel or a drag took over, the chapter changed, the list was
    /// measured again.
    pub fn cancel_glide(&mut self) { self.glide = None; }

    #[cfg(test)]
    fn is_gliding(&self) -> bool { self.glide.is_some() }

    pub fn fraction(&self) -> f32 {
        let (offset, content, viewport) = self.list.estimated_scroll_metrics();
        let max = (content - viewport).max(px(0.));
        if max == px(0.) { 0. } else { (offset / max).clamp(0., 1.) }
    }

    pub fn at_end(&self) -> bool {
        let (offset, content, viewport) = self.list.estimated_scroll_metrics();
        offset >= content - viewport - px(2.)
    }

    pub fn at_start(&self) -> bool { self.list.logical_scroll_top().item_ix == 0 && self.list.logical_scroll_top().offset_in_item == px(0.) }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glide_slides_from_start_to_target() {
        let now = Instant::now();
        let glide = Glide::new(0., 640., now);
        assert_eq!(glide.sample(now), (0., false));
        // out fast, in slow: the first frame covers more than an even pace would, the last less
        let frame = Duration::from_millis(16);
        let even = 640. * frame.as_secs_f32() / glide.duration.as_secs_f32();
        let (first, _) = glide.sample(now + frame);
        let (last, _) = glide.sample(now + glide.duration - frame);
        assert!(first > even, "{first} <= {even}");
        assert!(640. - last < even, "{} >= {even}", 640. - last);
        // and it lands exactly on the target
        assert_eq!(glide.sample(now + glide.duration), (640., true));
        assert_eq!(glide.sample(now + glide.duration + Duration::from_millis(20)), (640., true));
    }

    #[test]
    fn glide_never_jumps_or_turns_back() {
        let now = Instant::now();
        let glide = Glide::new(120., 920., now);
        let mut last = 120.;
        for frame in 1..=30 {
            let (goal, done) = glide.sample(now + Duration::from_millis(frame * 13));
            assert!(goal >= last && goal <= 920., "frame {frame}: {goal}");
            assert_eq!(done, frame * 13 >= glide.duration.as_millis() as u64);
            last = goal;
        }
    }

    #[test]
    fn presses_pile_up_into_one_run() {
        let now = Instant::now();
        let mut glide = Glide::new(0., 640., now);
        // a frame has gone by: the list was asked for where the glide had got to
        let mid = now + Duration::from_millis(50);
        glide.at = glide.sample(mid).0;
        glide.retarget(640., mid);
        // from where the list is, to the old target plus the new distance
        assert_eq!(glide.from, glide.at);
        assert_eq!(glide.to, 1280.);
        assert_eq!(glide.to - glide.from, 640. - glide.at + 640.);
        // and it goes on from there rather than starting over
        assert_eq!(glide.sample(mid), (glide.at, false));
        assert_eq!(glide.sample(mid + glide.duration), (1280., true));
    }

    #[test]
    fn glide_up_ends_at_the_top() {
        let now = Instant::now();
        let glide = Glide::new(400., 0., now);
        let (goal, done) = glide.sample(now + glide.duration);
        assert_eq!((goal, done), (0., true));
        let (goal, _) = glide.sample(now + glide.duration / 2);
        assert!(goal < 400. && goal > 0.);
    }

    #[test]
    fn glide_duration_scales_with_distance() {
        let lines = glide_duration(64.);
        let page = glide_duration(800.);
        let run = glide_duration(20_000.);
        // two lines: a blink; a page: most of a third of a second; any longer run: the cap
        assert!(lines >= Duration::from_millis(160) && lines < Duration::from_millis(200), "{lines:?}");
        assert!(page > lines && page < Duration::from_millis(420), "{page:?}");
        assert!(run >= Duration::from_millis(519) && run <= Duration::from_millis(520), "{run:?}");
    }

    #[test]
    fn a_long_run_never_outruns_one_frame() {
        // an empty list takes every step whole, so what it was asked for is what it got
        let mut viewport = ScrollViewport::default();
        let now = Instant::now();
        viewport.glide_lines(2000., now, false);
        assert!(viewport.is_gliding());
        let mut asked = px(0.);
        let mut frames = 0;
        loop {
            let moving = viewport.step(now + Duration::from_millis(frames * 16));
            let got = viewport.list.logical_scroll_top().offset_in_item;
            let step = got - asked;
            assert!(step <= px(GLIDE_MAX_STEP) && step >= px(0.), "frame {frames}: {step:?}");
            asked = got;
            frames += 1;
            assert!(frames < 1000, "the glide never ended");
            if !moving { break }
        }
        // it gets there all the same, in far more frames than the clock alone would have taken
        assert_eq!(asked, px(64_000.));
        assert!(frames >= 64_000 / 320);
        assert!(!viewport.is_gliding());
    }

    #[test]
    fn reduce_motion_jumps_at_once() {
        let mut viewport = ScrollViewport::default();
        viewport.glide_lines(2., Instant::now(), true);
        assert!(!viewport.is_gliding());
        // the whole distance was asked for in one go, two lines down
        assert_eq!(viewport.list.logical_scroll_top().offset_in_item, px(64.));
    }
}
