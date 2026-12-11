//! Frame-work measurement for the Phase 1 gate, and the scripted scroll that exercises it.
//!
//! `FrameProbe` times the view's frame from the start of `render` to the end of its paint pass
//! (a zero-size canvas painted last). That is element building, list layout and scene
//! building; it excludes the Metal encode/commit that follows (GPUI's own journal is behind its
//! `profiler` feature). It records only while a [`ScrollBench`] is running.

use gpui::{ListState, point, px};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Samples {
    recording: bool,
    started: Option<Instant>,
    previous_start: Option<Instant>,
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
        s.recording = on;
        s.previous_start = None;
    }

    pub fn begin(&self) {
        let mut s = self.0.borrow_mut();
        if !s.recording {
            return;
        }
        let now = Instant::now();
        if let Some(previous) = s.previous_start.replace(now) {
            s.interval_ms.push((now - previous).as_secs_f32() * 1000.0);
        }
        s.started = Some(now);
    }

    pub fn end(&self) {
        let mut s = self.0.borrow_mut();
        if let Some(started) = s.started.take()
            && s.recording
        {
            s.work_ms.push(started.elapsed().as_secs_f32() * 1000.0);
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

    /// One frame of scrolling. Returns the report once the window has elapsed.
    pub fn step(&mut self, list: &ListState, history_pending: bool) -> Option<String> {
        let offset = -list.scroll_px_offset_for_scrollbar().y.as_f32();
        let max = list.max_offset_for_scrollbar().y.as_f32();
        let at_top = offset < 8.0;
        let top = list.logical_scroll_top().item_ix;
        self.highest_item = self.highest_item.max(top);
        self.top_item_min = self.top_item_min.min(top);
        let now = Instant::now();
        let dt = self
            .last
            .replace(now)
            .map_or(0.0, |last| (now - last).as_secs_f32().min(0.05));
        if now >= self.until {
            self.probe.set_recording(false);
            return Some(format!(
                "{{{},\"scrolledPx\":{:.0},\"topItemMin\":{},\"topItemMax\":{}}}",
                self.probe.summarize(),
                self.scrolled_px,
                self.top_item_min,
                self.highest_item
            ));
        }
        if self.direction < 0.0 && at_top {
            if history_pending {
                return None; // wait for older rows to page in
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
        let next = (offset + self.direction * step).clamp(0.0, max);
        list.set_offset_from_scrollbar(point(px(0.0), px(-next)));
        self.scrolled_px += step;
        None
    }
}
