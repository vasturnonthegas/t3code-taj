//! T1: the timeline's scroll contract on the simulated platform (R7 §6 C2 acceptance).

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Entity, Pixels, ScrollDelta, TestAppContext, WindowHandle, base::Root,
    point, px, size,
};
use std::sync::atomic::{AtomicI64, Ordering};

use serde_json::Value;
use t3_chat_rows::fixture;
use t3_state::ThreadId;
use t3_timeline::{Entry, Follow, PILL_DELAY, TimelineView};

const VIEWPORT: f32 = 600.;

fn item(i: usize) -> Value {
    let text = format!("Message {i}\nsecond line of {i}");
    let id = format!("r{i}");
    if i.is_multiple_of(2) {
        fixture::user_message("t1", &id, i as i64, &text)
    } else {
        fixture::assistant_message("t1", &id, i as i64, &text, false)
    }
}

fn snapshot(range: std::ops::Range<usize>) -> Value {
    fixture::snapshot("t1", "T", range.map(item).collect())
}

fn upsert(item: Value) -> Value {
    static SEQUENCE: AtomicI64 = AtomicI64::new(1);
    fixture::upsert(SEQUENCE.fetch_add(1, Ordering::Relaxed) + 1, item)
}

struct Harness {
    window: WindowHandle<Root>,
    view: Entity<TimelineView>,
}

impl Harness {
    fn new(cx: &mut TestAppContext, rows: usize) -> Self {
        cx.update(|cx| {
            t3_ui::init(cx);
            t3_timeline::init(cx);
        });
        let state = cx.update(t3_state::new_app_state);
        let mut view = None;
        let window = cx.open_window(size(px(800.), px(VIEWPORT)), |window, cx| {
            let timeline = cx.new(|cx| TimelineView::new(state, window, cx));
            view = Some(timeline.clone());
            Root::new(timeline, window, cx)
        });
        let harness = Self {
            window,
            view: view.expect("view"),
        };
        harness.view.update(cx, |view, cx| {
            view.open(Some(ThreadId("t1".into())), cx);
            view.apply_stream_item(&snapshot(0..rows), cx);
        });
        harness.frame(cx);
        harness
    }

    fn frame(&self, cx: &mut TestAppContext) {
        cx.update_window(self.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        })
        .unwrap();
    }

    fn feed(&self, cx: &mut TestAppContext, item: Value) {
        self.view
            .update(cx, |view, cx| view.apply_stream_item(&item, cx));
        self.frame(cx);
    }

    fn bounds(&self, cx: &mut TestAppContext, id: &str) -> Option<Bounds<Pixels>> {
        let id = gpui_kit::SharedString::from(format!("timeline.row-{id}"));
        cx.update_window(self.window.into(), |_, window, _| {
            window.try_find(id).map(|element| element.bounds())
        })
        .unwrap()
    }

    fn wheel(&self, cx: &mut TestAppContext, dy: f32) {
        cx.update_window(self.window.into(), |_, window, cx| {
            window.scroll(
                "timeline.root",
                ScrollDelta::Pixels(point(px(0.), px(dy))),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        self.frame(cx);
    }

    fn follow(&self, cx: &mut TestAppContext) -> Follow {
        self.view.read_with(cx, |view, _| view.follow())
    }
}

fn bottom_visible(bounds: Option<Bounds<Pixels>>) -> bool {
    bounds.is_some_and(|b| b.bottom() <= px(VIEWPORT) && b.bottom() > px(VIEWPORT - 120.))
}

#[gpui_kit::test]
fn appending_200_rows_while_following_stays_at_the_end(cx: &mut TestAppContext) {
    let harness = Harness::new(cx, 20);
    assert!(bottom_visible(harness.bounds(cx, "r19")));
    for i in 20..220 {
        harness.feed(cx, upsert(item(i)));
    }
    assert_eq!(harness.follow(cx), Follow::Following);
    assert!(
        bottom_visible(harness.bounds(cx, "r219")),
        "last row at the end"
    );
    assert!(harness.bounds(cx, "r20").is_none());
}

#[gpui_kit::test]
fn streaming_growth_keeps_the_end_and_only_changes_the_streaming_row(cx: &mut TestAppContext) {
    let harness = Harness::new(cx, 10);
    let mut text = String::new();
    for chunk in 0..40 {
        text.push_str(&format!("chunk {chunk} streams in. "));
        if chunk % 6 == 5 {
            text.push('\n');
        }
        let mut streaming = item(11);
        streaming["text"] = text.clone().into();
        streaming["streaming"] = true.into();
        streaming["status"] = "running".into();
        harness.feed(cx, upsert(streaming));
        assert!(bottom_visible(harness.bounds(cx, "r11")), "chunk {chunk}");
    }
    let shown = harness.view.read_with(cx, |view, _| view.entries().len());
    assert_eq!(shown, 11);
}

#[gpui_kit::test]
fn scrolling_up_releases_and_appends_do_not_move_the_reader(cx: &mut TestAppContext) {
    let harness = Harness::new(cx, 60);
    harness.wheel(cx, 400.);
    assert!(!harness.follow(cx).is_following());
    let reading = (40..60)
        .map(|i| format!("r{i}"))
        .find(|id| harness.bounds(cx, id).is_some_and(|b| b.top() > px(0.)))
        .expect("a visible row");
    let before = harness.bounds(cx, &reading).unwrap();
    for i in 60..90 {
        harness.feed(cx, upsert(item(i)));
    }
    let after = harness.bounds(cx, &reading).unwrap();
    assert_eq!(before.top(), after.top());
    assert!(harness.follow(cx).wants_pill());

    let pill = cx
        .update_window(harness.window.into(), |_, window, _| {
            window.try_find("timeline.scroll-to-end").is_some()
        })
        .unwrap();
    assert!(!pill, "pill waits for its delay");
    cx.executor().advance_clock(PILL_DELAY);
    cx.run_until_parked();
    harness.frame(cx);
    cx.update_window(harness.window.into(), |_, window, cx| {
        window.click("timeline.scroll-to-end", cx);
        window.render_frame(cx);
    })
    .unwrap();
    harness.frame(cx);
    assert_eq!(harness.follow(cx), Follow::Following);
    assert!(bottom_visible(harness.bounds(cx, "r89")));
}

#[gpui_kit::test]
fn wheel_down_inside_the_end_band_keeps_following(cx: &mut TestAppContext) {
    let harness = Harness::new(cx, 60);
    harness.wheel(cx, -200.);
    assert_eq!(harness.follow(cx), Follow::Following);
    harness.wheel(cx, 20.);
    assert_eq!(harness.follow(cx), Follow::Released { at_end: true });
    harness.feed(cx, upsert(item(60)));
    harness.wheel(cx, -400.);
    assert_eq!(harness.follow(cx), Follow::Following);
}

#[gpui_kit::test]
fn loading_earlier_history_keeps_the_same_row_under_the_same_pixel(cx: &mut TestAppContext) {
    let harness = Harness::new(cx, 200);
    let earlier = harness.view.read_with(cx, |view, _| view.earlier());
    assert_eq!(earlier, 125);
    harness.wheel(cx, 300.);
    let reading = (125..200)
        .map(|i| format!("r{i}"))
        .find(|id| harness.bounds(cx, id).is_some_and(|b| b.top() > px(0.)))
        .expect("a visible row");
    let before = harness.bounds(cx, &reading).unwrap();
    harness.view.update(cx, |view, cx| view.load_earlier(cx));
    harness.frame(cx);
    let after = harness.bounds(cx, &reading).unwrap();
    assert!(
        (after.top() - before.top()).abs() <= px(4.),
        "{before:?} {after:?}"
    );
    assert_eq!(harness.view.read_with(cx, |view, _| view.earlier()), 75);
}

#[gpui_kit::test]
fn scrolling_to_the_top_loads_older_pages(cx: &mut TestAppContext) {
    let harness = Harness::new(cx, 200);
    for _ in 0..40 {
        harness.wheel(cx, 600.);
    }
    assert_eq!(harness.view.read_with(cx, |view, _| view.earlier()), 0);
    assert!(harness.bounds(cx, "r0").is_some());
}

#[gpui_kit::test]
fn a_far_jump_leaves_a_gap_row_that_loads_on_click(cx: &mut TestAppContext) {
    let harness = Harness::new(cx, 300);
    let revealed = harness
        .view
        .update(cx, |view, cx| view.reveal(&"r10".into(), cx));
    assert!(revealed);
    harness.frame(cx);
    assert!(harness.bounds(cx, "r10").is_some());
    let gap = harness.view.read_with(cx, |view, _| {
        view.entries().iter().find_map(|entry| match entry {
            Entry::Gap { seam, hidden } => Some((seam.to_string(), *hidden)),
            Entry::Row(_) => None,
        })
    });
    assert_eq!(gap, Some(("r225".into(), 175)));
    harness
        .view
        .update(cx, |view, cx| view.fill_gap(&"r225".into(), cx));
    let hidden = harness.view.read_with(cx, |view, _| {
        view.entries()
            .iter()
            .filter_map(|entry| match entry {
                Entry::Gap { hidden, .. } => Some(*hidden),
                Entry::Row(_) => None,
            })
            .sum::<usize>()
    });
    assert_eq!(hidden, 125);
}

#[gpui_kit::test]
fn switching_threads_remembers_a_released_position(cx: &mut TestAppContext) {
    let harness = Harness::new(cx, 60);
    harness.wheel(cx, 500.);
    let saved = harness.view.read_with(cx, |view, _| view.position());
    let saved = saved.expect("released position");
    harness.view.update(cx, |view, cx| {
        view.open(Some(ThreadId("t2".into())), cx);
        view.open(Some(ThreadId("t1".into())), cx);
        view.apply_stream_item(&snapshot(0..60), cx);
    });
    harness.frame(cx);
    let restored = harness.view.read_with(cx, |view, _| view.position());
    assert_eq!(restored, Some(saved));
}

#[gpui_kit::test]
fn reopening_onto_rows_that_now_fit_follows_again(cx: &mut TestAppContext) {
    let harness = Harness::new(cx, 60);
    harness.wheel(cx, 500.);
    let saved = harness.view.read_with(cx, |view, _| view.position());
    let row: usize = saved.expect("released position").row[1..].parse().unwrap();
    harness.view.update(cx, |view, cx| {
        view.open(Some(ThreadId("t2".into())), cx);
        view.open(Some(ThreadId("t1".into())), cx);
        view.apply_stream_item(&snapshot(row..row + 2), cx);
    });
    harness.frame(cx);
    cx.executor().advance_clock(PILL_DELAY);
    cx.run_until_parked();
    harness.frame(cx);
    assert_eq!(harness.follow(cx), Follow::Following);
    assert!(!harness.view.read_with(cx, |view, _| view.pill_visible()));
}
