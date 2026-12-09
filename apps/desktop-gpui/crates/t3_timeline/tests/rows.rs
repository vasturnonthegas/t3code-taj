//! T1: model rows drawn through the timeline (R7 §6 C4/C5 acceptance): every golden fixture
//! renders at widths 320–1600, approvals are actionable, a user message copies its source, wake
//! rows keep their ids, a final reply offers copy, a 500-row thread lays out only what is visible, and open entries survive
//! 1,000 appended rows.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Entity, SharedString, TestAppContext, WindowHandle, base::Root, px, size,
};
use serde_json::{Value, json};
use t3_chat_rows::fixture;
use t3_protocol::OrchestrationV2TurnItem as TurnItem;
use t3_state::ThreadId;
use t3_timeline::TimelineView;

struct Harness {
    window: WindowHandle<Root>,
    view: Entity<TimelineView>,
}

impl Harness {
    fn new(cx: &mut TestAppContext, thread: &str, width: f32, height: f32) -> Self {
        cx.update(|cx| {
            t3_ui::init(cx);
            t3_timeline::init(cx);
        });
        let state = cx.update(t3_state::new_app_state);
        let mut view = None;
        let window = cx.open_window(size(px(width), px(height)), |window, cx| {
            let timeline = cx.new(|cx| TimelineView::new(state, window, cx));
            view = Some(timeline.clone());
            Root::new(timeline, window, cx)
        });
        let view = view.expect("view");
        let thread = ThreadId(thread.into());
        view.update(cx, |view, cx| view.open(Some(thread), cx));
        Self { window, view }
    }

    fn apply(&self, cx: &mut TestAppContext, item: &Value) {
        self.view
            .update(cx, |view, cx| view.apply_stream_item(item, cx));
    }

    fn frame(&self, cx: &mut TestAppContext) {
        cx.update_window(self.window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        })
        .unwrap();
    }

    fn has(&self, cx: &mut TestAppContext, id: impl Into<SharedString>) -> bool {
        let id = id.into();
        cx.update_window(self.window.into(), |_, window, _| {
            window.try_find(id).is_some()
        })
        .unwrap()
    }

    fn click(&self, cx: &mut TestAppContext, id: &str) {
        let id = SharedString::from(id.to_owned());
        cx.update_window(self.window.into(), |_, window, cx| window.click(id, cx))
            .unwrap();
        self.frame(cx);
    }

    fn hover(&self, cx: &mut TestAppContext, id: &str) {
        let id = SharedString::from(id.to_owned());
        cx.update_window(self.window.into(), |_, window, cx| window.hover(id, cx))
            .unwrap();
        self.frame(cx);
    }

    /// Opens every collapsed turn and attempt fold.
    fn expand_folds(&self, cx: &mut TestAppContext) {
        let folds: Vec<String> = self.view.read_with(cx, |view, _| {
            view.doc()
                .rows()
                .iter()
                .filter(|row| matches!(row.kind(), "turn-fold" | "attempt-fold"))
                .map(|row| format!("timeline.row-{}.fold", row.id))
                .collect()
        });
        for fold in folds {
            if self.has(cx, fold.clone()) {
                self.click(cx, &fold);
            }
        }
    }

    fn row_ids(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.view.read_with(cx, |view, _| {
            view.doc().rows().iter().map(|r| r.id.to_string()).collect()
        })
    }
}

fn golden_files() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../t3_chat_model/tests/fixtures");
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("fixtures")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files
}

fn stream(path: &Path) -> Vec<Value> {
    let golden: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("read")).expect("json");
    golden["stream"].as_array().expect("stream").clone()
}

fn thread_of(stream: &[Value]) -> String {
    stream
        .iter()
        .find_map(|item| item["projection"]["thread"]["id"].as_str())
        .expect("snapshot")
        .to_owned()
}

fn upsert(item: Value) -> Value {
    static SEQUENCE: AtomicI64 = AtomicI64::new(10);
    fixture::upsert(SEQUENCE.fetch_add(1, Ordering::Relaxed), item)
}

#[gpui_kit::test]
fn every_golden_fixture_renders_at_every_width(cx: &mut TestAppContext) {
    let files = golden_files();
    assert!(files.len() >= 16, "found {}", files.len());
    for file in &files {
        let stream = stream(file);
        let thread = thread_of(&stream);
        for width in [320., 800., 1600.] {
            let harness = Harness::new(cx, &thread, width, 4000.);
            for item in &stream {
                harness.apply(cx, item);
                harness.frame(cx);
            }
            harness.expand_folds(cx);
            let rows = harness.row_ids(cx);
            let name = file
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            assert!(!rows.is_empty(), "{name} has rows");
            for id in rows {
                assert!(
                    harness.has(cx, format!("timeline.row-{id}")),
                    "{name} at {width}px draws row {id}"
                );
            }
        }
    }
}

#[gpui_kit::test]
fn a_pending_approval_offers_its_decisions(cx: &mut TestAppContext) {
    let file = golden_files()
        .into_iter()
        .find(|path| path.ends_with("approval_pending.json"))
        .expect("approval fixture");
    let stream = stream(&file);
    let harness = Harness::new(cx, &thread_of(&stream), 900., 4000.);
    // The golden "approval pending" checkpoint.
    for item in &stream[..23] {
        harness.apply(cx, item);
    }
    harness.frame(cx);
    let approvals: Vec<String> = harness.view.read_with(cx, |view, _| {
        view.doc()
            .rows()
            .iter()
            .flat_map(|row| row.work_entries())
            .filter(|entry| matches!(entry.item(), Some(TurnItem::ApprovalRequest(_))))
            .map(|entry| entry.id.clone())
            .collect()
    });
    assert!(!approvals.is_empty(), "fixture has an approval");
    let pending = approvals
        .iter()
        .find(|id| harness.has(cx, format!("timeline.approval-{id}")))
        .expect("a pending approval card");
    for decision in ["accept", "decline"] {
        assert!(
            harness.has(cx, format!("timeline.approval-{pending}.{decision}")),
            "{decision} button"
        );
    }
}

#[gpui_kit::test]
fn copying_a_user_message_returns_its_source(cx: &mut TestAppContext) {
    let source = "Fix **this** `bug`:\n\n- one\n- two";
    let harness = Harness::new(cx, "t1", 900., 600.);
    harness.apply(
        cx,
        &fixture::snapshot(
            "t1",
            "T",
            vec![fixture::user_message("t1", "u1", 1, source)],
        ),
    );
    harness.frame(cx);
    harness.hover(cx, "timeline.row-u1");
    harness.click(cx, "timeline.row-u1.copy");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some(source));
}

#[gpui_kit::test]
fn a_final_reply_without_work_offers_copy(cx: &mut TestAppContext) {
    let reply = "## Done\n\nAll **good**.";
    let harness = Harness::new(cx, "t1", 900., 600.);
    harness.apply(
        cx,
        &fixture::snapshot(
            "t1",
            "T",
            vec![
                fixture::user_message("t1", "u1", 1, "hi"),
                fixture::assistant_message("t1", "a1", 2, reply, false),
            ],
        ),
    );
    harness.frame(cx);
    let row = harness.view.read_with(cx, |view, _| {
        view.doc()
            .rows()
            .iter()
            .find(|row| row.kind() == "assistant-message")
            .map(|row| row.id.to_string())
            .expect("assistant row")
    });
    harness.click(cx, &format!("timeline.row-{row}.copy"));
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some(reply));
}

#[gpui_kit::test]
fn thread_watch_wakes_draw_one_line_with_their_ids(cx: &mut TestAppContext) {
    let harness = Harness::new(cx, "orc", 900., 600.);
    let wake = json!({"kind": "thread_watch", "threadId": "w1", "runId": "r1",
        "status": "completed"});
    harness.apply(
        cx,
        &fixture::snapshot(
            "orc",
            "Orchestrator",
            vec![fixture::notification(
                "orc",
                "n1",
                1,
                wake,
                "\"Say hello\" finished",
            )],
        ),
    );
    harness.frame(cx);
    assert!(harness.has(cx, "wake.open-n1"));
    assert!(harness.has(cx, "wake.status-n1"));
}

fn command(id: &str, ordinal: i64) -> Value {
    fixture::item(
        "t1",
        id,
        ordinal,
        "command_execution",
        json!({"input": format!("echo {id}"), "output": format!("{id}\n"), "exitCode": 0}),
    )
}

fn long_thread(rows: usize) -> Vec<Value> {
    (0..rows as i64)
        .map(|i| match i % 3 {
            0 => fixture::user_message("t1", &format!("u{i}"), i, &format!("Question {i}")),
            1 => command(&format!("c{i}"), i),
            _ => fixture::assistant_message(
                "t1",
                &format!("a{i}"),
                i,
                &format!("Answer {i} with `code` and a [link](https://example.com)."),
                false,
            ),
        })
        .collect()
}

#[gpui_kit::test]
fn a_500_row_thread_lays_out_only_what_is_visible(cx: &mut TestAppContext) {
    let harness = Harness::new(cx, "t1", 900., 600.);
    harness.apply(cx, &fixture::snapshot("t1", "T", long_thread(500)));
    harness.frame(cx);
    let rows = harness.row_ids(cx);
    assert!(rows.len() >= 300, "{} rows", rows.len());
    let drawn = rows
        .iter()
        .filter(|id| harness.has(cx, format!("timeline.row-{id}")))
        .count();
    assert!(drawn > 0 && drawn < 40, "drew {drawn} of {}", rows.len());
}

#[gpui_kit::test]
fn an_open_entry_survives_1000_appended_rows(cx: &mut TestAppContext) {
    let harness = Harness::new(cx, "t1", 900., 600.);
    harness.apply(cx, &fixture::snapshot("t1", "T", long_thread(30)));
    harness.frame(cx);
    harness.click(cx, "timeline.row-turn-fold:runless:u27.fold");
    let (row, entry, item) = harness.view.read_with(cx, |view, _| {
        let row = view
            .doc()
            .rows()
            .iter()
            .rev()
            .find(|row| !row.work_entries().is_empty())
            .expect("a work row");
        let entry = &row.work_entries()[0];
        (
            row.id.to_string(),
            entry.id.clone(),
            entry.item().cloned().expect("item"),
        )
    });
    let host = harness
        .view
        .read_with(cx, |view, _| view.host().cloned())
        .expect("host");
    host.update(cx, |host, cx| {
        host.toggle_entry(&row, &entry, Some(&item), cx)
    });
    harness.frame(cx);
    assert!(harness.has(cx, format!("timeline.entry-{entry}")));

    for i in 30..1030 {
        let item = if i % 2 == 0 {
            fixture::user_message("t1", &format!("u{i}"), i, "more")
        } else {
            command(&format!("c{i}"), i)
        };
        harness.apply(cx, &upsert(item));
    }
    harness.frame(cx);
    host.read_with(cx, |host, _| assert!(host.is_open(&entry)));
    assert!(
        harness.row_ids(cx).contains(&row),
        "the turn stays unfolded and its row id is stable"
    );
}
