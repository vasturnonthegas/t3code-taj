//! Frame-work measurement for the Phase 1 gate, and the scripted scroll that exercises it.
//!
//! `FrameProbe` reads GPUI's profiler frame events (only with the `bench-probe` feature; without
//! it the probe is a no-op and the bench flag is refused at startup). A frame's work is measured
//! from `FrameTiming::draw_start` to the paired `PresentTiming::present_end`; on macOS that end is
//! recorded when the platform window's Metal encode/commit path returns. Idle time before the
//! draw is outside the interval. GPUI does not expose the part of `CAMetalLayer.nextDrawable()`
//! that may block inside presentation, or separate hooks around its rare transactional present
//! path, so those waits cannot be subtracted without patching GPUI. Samples are recorded only
//! for frames whose scroll offset changed.

use gpui::{
    App, ListState, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, Window,
    point, px,
};
use std::time::{Duration, Instant};

pub use imp::FrameProbe;

#[cfg(feature = "bench-probe")]
mod imp {
    use super::Stats;
    use gpui::WindowId;
    use gpui::profiler::{FrameEvent, FrameTiming, FrameTimingCollector};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Instant;

    /// Pairs one window's draw and present events the way GPUI's `WindowProfiler` does: a single
    /// pending draw, replaced by every newer draw and consumed by the next present. GPUI drops a
    /// present when the frame sample is invalid and a draw when power was interrupted, so neither
    /// side may be queued; a dropped event then loses one sample instead of shifting the rest.
    #[derive(Default)]
    pub(super) struct FramePairer {
        window: Option<WindowId>,
        /// Render-time marks: when the root view rendered, and whether that frame scrolled.
        /// Render runs inside `Window::draw`, so a mark belongs to the draw whose
        /// `[draw_start, draw_end]` contains it and can never apply to another frame.
        marks: Vec<(Instant, bool)>,
        pending: Option<Pending>,
        previous_draw_start: Option<Instant>,
        /// `(work, interval)` per counted frame, so both series always have the same length.
        pub(super) samples: Vec<(f32, f32)>,
    }

    struct Pending {
        draw: FrameTiming,
        scrolled: bool,
        interval: Option<f32>,
    }

    fn ms(duration: std::time::Duration) -> f32 {
        duration.as_secs_f32() * 1000.0
    }

    impl FramePairer {
        pub(super) fn mark(&mut self, window: WindowId, at: Instant, scrolled: bool) {
            self.window = Some(window);
            // Bounded: marks for draws GPUI never reported are pruned by later draws.
            if self.marks.len() >= 64 {
                self.marks.remove(0);
            }
            self.marks.push((at, scrolled));
        }

        pub(super) fn feed(&mut self, event: FrameEvent) {
            match event {
                FrameEvent::Draw(draw) if Some(draw.window_id) == self.window => {
                    let interval = self
                        .previous_draw_start
                        .replace(draw.draw_start)
                        .map(|previous| ms(draw.draw_start.saturating_duration_since(previous)));
                    let scrolled = self.marks.iter().any(|(at, scrolled)| {
                        *scrolled && *at >= draw.draw_start && *at <= draw.draw_end
                    });
                    self.marks.retain(|(at, _)| *at > draw.draw_end);
                    // A draw that was never presented is discarded, as GPUI does.
                    self.pending = Some(Pending {
                        draw,
                        scrolled,
                        interval,
                    });
                }
                FrameEvent::Present(present) if Some(present.window_id) == self.window => {
                    let Some(pending) = self.pending.take() else {
                        return;
                    };
                    if !pending.scrolled || present.present_end < pending.draw.draw_end {
                        return;
                    }
                    if let Some(interval) = pending.interval {
                        let work = ms(present
                            .present_end
                            .saturating_duration_since(pending.draw.draw_start));
                        self.samples.push((work, interval));
                    }
                }
                _ => {}
            }
        }
    }

    #[derive(Default)]
    struct Samples {
        recording: bool,
        restore_trace: bool,
        collector: Option<FrameTimingCollector>,
        pairer: FramePairer,
    }

    #[derive(Clone)]
    pub struct FrameProbe(Rc<RefCell<Samples>>);

    impl FrameProbe {
        pub fn new() -> Self {
            FrameProbe(Rc::default())
        }

        pub fn set_recording(&self, on: bool) {
            let mut s = self.0.borrow_mut();
            if on {
                let already_enabled = gpui::profiler::trace_enabled();
                if !already_enabled {
                    gpui::profiler::set_trace_enabled(true);
                }
                s.recording = true;
                s.restore_trace = !already_enabled;
                s.collector = Some(FrameTimingCollector::new());
                s.pairer = FramePairer::default();
            } else {
                s.recording = false;
                if s.restore_trace {
                    gpui::profiler::set_trace_enabled(false);
                }
                s.restore_trace = false;
                s.collector = None;
            }
        }

        /// Drains profiler events emitted by earlier frames. Events become visible only after the
        /// frame's draw/present pass, so this runs at the start of the next render.
        pub fn collect_events(&self) {
            let mut s = self.0.borrow_mut();
            if !s.recording {
                return;
            }
            let events = s
                .collector
                .as_mut()
                .map(FrameTimingCollector::collect_unseen)
                .unwrap_or_default();
            for event in events {
                s.pairer.feed(event);
            }
        }

        /// Marks the frame `window` is drawing right now (call from render).
        pub fn mark_frame(&self, window: WindowId, scrolled: bool) {
            let mut s = self.0.borrow_mut();
            if s.recording {
                s.pairer.mark(window, Instant::now(), scrolled);
            }
        }

        pub(super) fn summarize(&self) -> String {
            let s = self.0.borrow();
            let samples = &s.pairer.samples;
            let work: Vec<f32> = samples.iter().map(|(work, _)| *work).collect();
            let interval: Vec<f32> = samples.iter().map(|(_, interval)| *interval).collect();
            format!(
                "\"frames\":{},\"frameWorkMs\":{},\"frameIntervalMs\":{}",
                samples.len(),
                Stats::of(&work).json(),
                Stats::of(&interval).json()
            )
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use gpui::profiler::PresentTiming;
        use std::time::Duration;

        const WINDOW: u64 = 7;

        struct Clock(Instant);

        impl Clock {
            fn at(&self, ms: u64) -> Instant {
                self.0 + Duration::from_millis(ms)
            }
        }

        fn draw(window: u64, start: Instant, end: Instant) -> FrameEvent {
            FrameEvent::Draw(FrameTiming {
                window_id: WindowId::from(window),
                dirty_at: None,
                invalidations: 1,
                draw_start: start,
                draw_end: end,
                refresh_interval: None,
                signal_at: None,
                phases: Default::default(),
            })
        }

        fn present(window: u64, start: Instant, end: Instant) -> FrameEvent {
            FrameEvent::Present(PresentTiming {
                window_id: WindowId::from(window),
                present_start: start,
                present_end: end,
                animation_interval: None,
            })
        }

        /// Frame `n` starts at `10n` ms: render mark at +1, draw ends at +4, present ends at +4+n
        /// so each frame's work (5+n ms) identifies it.
        fn frame(
            pairer: &mut FramePairer,
            clock: &Clock,
            n: u64,
            emit_draw: bool,
            emit_present: bool,
        ) {
            let base = 10 * n;
            pairer.mark(WindowId::from(WINDOW), clock.at(base + 1), true);
            if emit_draw {
                pairer.feed(draw(WINDOW, clock.at(base), clock.at(base + 4)));
            }
            if emit_present {
                pairer.feed(present(WINDOW, clock.at(base + 4), clock.at(base + 5 + n)));
            }
        }

        fn works(pairer: &FramePairer) -> Vec<u64> {
            pairer
                .samples
                .iter()
                .map(|(work, _)| work.round() as u64)
                .collect()
        }

        #[test]
        fn complete_frames_pair_in_order() {
            let clock = Clock(Instant::now());
            let mut pairer = FramePairer::default();
            for n in 0..4 {
                frame(&mut pairer, &clock, n, true, true);
            }
            // Frame 0 has no previous draw, so no interval, so no sample.
            assert_eq!(works(&pairer), [6, 7, 8]);
            assert!(
                pairer
                    .samples
                    .iter()
                    .all(|(_, interval)| interval.round() == 10.0)
            );
        }

        #[test]
        fn a_dropped_present_loses_one_sample_without_shifting() {
            let clock = Clock(Instant::now());
            let mut pairer = FramePairer::default();
            frame(&mut pairer, &clock, 0, true, true);
            frame(&mut pairer, &clock, 1, true, true);
            frame(&mut pairer, &clock, 2, true, false);
            frame(&mut pairer, &clock, 3, true, true);
            frame(&mut pairer, &clock, 4, true, true);
            assert_eq!(works(&pairer), [6, 8, 9]);
        }

        #[test]
        fn a_dropped_draw_loses_one_sample_without_shifting() {
            let clock = Clock(Instant::now());
            let mut pairer = FramePairer::default();
            frame(&mut pairer, &clock, 0, true, true);
            frame(&mut pairer, &clock, 1, true, true);
            // GPUI suppressed the draw, so its pending frame is empty and no present is emitted.
            frame(&mut pairer, &clock, 2, false, false);
            frame(&mut pairer, &clock, 3, true, true);
            frame(&mut pairer, &clock, 4, true, true);
            assert_eq!(works(&pairer), [6, 8, 9]);
            let intervals: Vec<u64> = pairer
                .samples
                .iter()
                .map(|(_, i)| i.round() as u64)
                .collect();
            assert_eq!(intervals, [10, 20, 10], "the gap spans the unreported draw");
        }

        #[test]
        fn back_to_back_draws_pair_the_present_with_the_newest() {
            let clock = Clock(Instant::now());
            let mut pairer = FramePairer::default();
            frame(&mut pairer, &clock, 0, true, true);
            frame(&mut pairer, &clock, 1, true, false);
            frame(&mut pairer, &clock, 2, true, true);
            frame(&mut pairer, &clock, 3, true, true);
            assert_eq!(works(&pairer), [7, 8]);
            assert_eq!(pairer.samples.len(), 2);
        }

        #[test]
        fn unscrolled_frames_and_other_windows_are_not_counted() {
            let clock = Clock(Instant::now());
            let mut pairer = FramePairer::default();
            frame(&mut pairer, &clock, 0, true, true);
            pairer.mark(WindowId::from(WINDOW), clock.at(11), false);
            pairer.feed(draw(WINDOW, clock.at(10), clock.at(14)));
            pairer.feed(draw(WINDOW + 1, clock.at(10), clock.at(14)));
            pairer.feed(present(WINDOW + 1, clock.at(14), clock.at(30)));
            pairer.feed(present(WINDOW, clock.at(14), clock.at(16)));
            frame(&mut pairer, &clock, 2, true, true);
            assert_eq!(works(&pairer), [7]);
        }
    }
}

#[cfg(not(feature = "bench-probe"))]
mod imp {
    use gpui::WindowId;

    /// Without `bench-probe` GPUI has no profiler; `--bench-scroll-ms` is refused at startup.
    #[derive(Clone, Default)]
    pub struct FrameProbe;

    impl FrameProbe {
        pub fn new() -> Self {
            FrameProbe
        }

        pub fn set_recording(&self, _on: bool) {}

        pub fn collect_events(&self) {}

        pub fn mark_frame(&self, _window: WindowId, _scrolled: bool) {}

        pub(super) fn summarize(&self) -> String {
            "\"frames\":0".into()
        }
    }
}

#[cfg(feature = "bench-probe")]
struct Stats {
    mean: f32,
    p50: f32,
    p95: f32,
    p99: f32,
    max: f32,
}

#[cfg(feature = "bench-probe")]
impl Stats {
    fn of(values: &[f32]) -> Stats {
        if values.is_empty() {
            return Stats {
                mean: 0.0,
                p50: 0.0,
                p95: 0.0,
                p99: 0.0,
                max: 0.0,
            };
        }
        let mut sorted = values.to_vec();
        sorted.sort_by(f32::total_cmp);
        let at = |q: f32| sorted[((sorted.len() - 1) as f32 * q).round() as usize];
        Stats {
            mean: sorted.iter().sum::<f32>() / sorted.len() as f32,
            p50: at(0.5),
            p95: at(0.95),
            p99: at(0.99),
            max: *sorted.last().unwrap(),
        }
    }

    fn json(&self) -> String {
        format!(
            "{{\"mean\":{:.3},\"p50\":{:.3},\"p95\":{:.3},\"p99\":{:.3},\"max\":{:.3}}}",
            self.mean, self.p50, self.p95, self.p99, self.max
        )
    }
}

pub enum BenchStep {
    /// The bench is still scrolling. `changed` is whether this frame's scroll offset moved.
    Scrolling {
        changed: bool,
    },
    /// A history load is in flight at the top. Do not request another animation frame; the
    /// store change that delivers the page (or its error) wakes the view instead.
    WaitingForHistory,
    Done(String),
}

/// Wheel-equivalent scrolling: 6,000 px/s towards older messages, reversing once when the
/// history is exhausted at the top (`bench/README.md` scroll gesture).
pub struct ScrollBench {
    until: Instant,
    last: Option<Instant>,
    direction: f32,
    reverse_left: f32,
    scrolled_px: f32,
    highest_item: usize,
    top_item_min: usize,
    probe: FrameProbe,
}

const SPEED_PX_PER_S: f32 = 6_000.0;
const REVERSE_PX: f32 = 6_000.0;

impl ScrollBench {
    pub fn new(duration: Duration, probe: FrameProbe) -> Self {
        probe.set_recording(true);
        ScrollBench {
            until: Instant::now() + duration,
            last: None,
            direction: -1.0,
            reverse_left: 0.0,
            scrolled_px: 0.0,
            highest_item: 0,
            top_item_min: usize::MAX,
            probe,
        }
    }

    pub fn at_top(list: &ListState) -> bool {
        let top = list.logical_scroll_top();
        top.item_ix == 0 && top.offset_in_item <= px(8.0)
    }

    fn scroll_offset(list: &ListState) -> f32 {
        -list.scroll_px_offset_for_scrollbar().y.as_f32()
    }

    /// One frame of scrolling, injected as a wheel event through the window's input path.
    pub fn step(
        &mut self,
        list: &ListState,
        history_pending: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> BenchStep {
        let top = list.logical_scroll_top().item_ix;
        self.highest_item = self.highest_item.max(top);
        self.top_item_min = self.top_item_min.min(top);
        let now = Instant::now();
        let dt = self
            .last
            .replace(now)
            .map_or(0.0, |last| (now - last).as_secs_f32().min(0.05));
        if now >= self.until {
            self.probe.collect_events();
            self.probe.set_recording(false);
            return BenchStep::Done(format!(
                "{{{},\"scrolledPx\":{:.0},\"topItemMin\":{},\"topItemMax\":{}}}",
                self.probe.summarize(),
                self.scrolled_px,
                self.top_item_min,
                self.highest_item
            ));
        }
        if self.direction < 0.0 && Self::at_top(list) {
            if history_pending {
                return BenchStep::WaitingForHistory;
            }
            self.direction = 1.0;
            self.reverse_left = REVERSE_PX;
        }
        let step = (SPEED_PX_PER_S * dt).min(if self.direction > 0.0 {
            self.reverse_left
        } else {
            f32::MAX
        });
        if self.direction > 0.0 {
            self.reverse_left -= step;
            if self.reverse_left <= 0.0 {
                self.direction = -1.0;
            }
        }
        let before = Self::scroll_offset(list);
        let bounds = list.viewport_bounds();
        let position = point(
            bounds.left() + bounds.size.width / 2.0,
            bounds.top() + bounds.size.height / 2.0,
        );
        // `direction < 0` is towards older messages. GPUI wheel deltas have the opposite sign:
        // positive delta.y moves the scroll top up towards the start.
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.0), px(-self.direction * step))),
                modifiers: Default::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }),
            cx,
        );
        let after = Self::scroll_offset(list);
        let moved = (after - before).abs();
        self.scrolled_px += moved;
        BenchStep::Scrolling {
            changed: moved > 0.0,
        }
    }
}
