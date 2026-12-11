//! Frame-work measurement for the Phase 1 gate, and the scripted scroll that exercises it.
//!
//! `FrameProbe` reads GPUI's profiler frame events. A frame's work is measured from
//! `FrameTiming::draw_start` to the matching `PresentTiming::present_end`; on macOS that end is
//! recorded when the platform window's Metal encode/commit path returns. Idle time before the
//! draw is outside the interval. GPUI does not expose the part of `CAMetalLayer.nextDrawable()`
//! that may block inside presentation, or separate hooks around its rare transactional present
//! path, so those waits cannot be subtracted without patching GPUI. Samples are recorded only
//! for frames whose scroll offset changed.

use gpui::profiler::{FrameEvent, FrameTiming, FrameTimingCollector};
use gpui::{
    App, ListState, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, Window,
    point, px,
};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Samples {
    recording: bool,
    restore_trace: bool,
    collector: Option<FrameTimingCollector>,
    frame_scrolled: VecDeque<bool>,
    pending_draws: VecDeque<(FrameTiming, Option<f32>)>,
    previous_draw: Option<FrameTiming>,
    work_ms: Vec<f32>,
    interval_ms: Vec<f32>,
}

#[derive(Clone)]
pub struct FrameProbe(Rc<RefCell<Samples>>);

impl FrameProbe {
    pub fn new(_armed: bool) -> Self {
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
            s.frame_scrolled.clear();
            s.pending_draws.clear();
            s.previous_draw = None;
            s.work_ms.clear();
            s.interval_ms.clear();
        } else {
            s.recording = false;
            if s.restore_trace {
                gpui::profiler::set_trace_enabled(false);
            }
            s.restore_trace = false;
            s.collector = None;
            s.frame_scrolled.clear();
            s.pending_draws.clear();
            s.previous_draw = None;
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
            match event {
                FrameEvent::Draw(draw) => {
                    let interval = s.previous_draw.map(|previous| {
                        draw.draw_start
                            .saturating_duration_since(previous.draw_start)
                            .as_secs_f32()
                            * 1000.0
                    });
                    s.previous_draw = Some(draw);
                    s.pending_draws.push_back((draw, interval));
                }
                FrameEvent::Present(present) => {
                    let Some((draw, interval)) = s.pending_draws.pop_front() else {
                        continue;
                    };
                    let scrolled = s.frame_scrolled.pop_front().unwrap_or(false);
                    if scrolled {
                        s.work_ms.push(
                            present
                                .present_end
                                .saturating_duration_since(draw.draw_start)
                                .as_secs_f32()
                                * 1000.0,
                        );
                        if let Some(interval) = interval {
                            s.interval_ms.push(interval);
                        }
                    }
                }
            }
        }
    }

    /// Marks the frame currently being rendered. GPUI emits its matching draw/present pair later
    /// in the same frame; FIFO order pairs it with this mark.
    pub fn mark_frame(&self, scrolled: bool) {
        let mut s = self.0.borrow_mut();
        if s.recording {
            s.frame_scrolled.push_back(scrolled);
        }
    }

    fn summarize(&self) -> String {
        let s = self.0.borrow();
        let work = Stats::of(&s.work_ms);
        let interval = Stats::of(&s.interval_ms);
        format!(
            "\"frames\":{},\"frameWorkMs\":{},\"frameIntervalMs\":{}",
            s.work_ms.len(),
            work.json(),
            interval.json()
        )
    }
}

struct Stats {
    mean: f32,
    p50: f32,
    p95: f32,
    p99: f32,
    max: f32,
}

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
