//! T1: row state against a fake server (R7 §6 C5 acceptance): command output is subscribed only
//! while its entry is open, an omitted body is fetched once, approvals dispatch their decision.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui_kit::{App, AppContext as _, Entity, Task, TestAppContext};
use serde_json::{Value, json};
use t3_chat_rows::{Detail, OutputFrames, RowBackend, RowHost, fixture};
use t3_protocol::OrchestrationV2TurnItem as TurnItem;

#[derive(Default)]
struct Fake {
    outputs: RefCell<Vec<mpsc::UnboundedSender<Result<Value, String>>>>,
    fetches: Cell<usize>,
    full_item: RefCell<Value>,
    dispatched: RefCell<Vec<Value>>,
}

impl Fake {
    fn live_subscriptions(&self) -> usize {
        self.outputs
            .borrow()
            .iter()
            .filter(|tx| !tx.is_closed())
            .count()
    }

    fn send(&self, frame: Value) {
        for tx in self.outputs.borrow().iter() {
            let _ = tx.unbounded_send(Ok(frame.clone()));
        }
    }
}

impl RowBackend for Fake {
    fn command_output(&self, _: &str, _: &str, _: &App) -> Option<OutputFrames> {
        let (tx, rx) = mpsc::unbounded();
        self.outputs.borrow_mut().push(tx);
        Some(rx.boxed_local())
    }

    fn get_turn_item(&self, _: &str, _: &str, _: &mut App) -> Option<Task<Result<Value, String>>> {
        self.fetches.set(self.fetches.get() + 1);
        Some(Task::ready(Ok(json!({"item": *self.full_item.borrow()}))))
    }

    fn dispatch(&self, command: Value, _: &mut App) -> Task<Result<Value, String>> {
        self.dispatched.borrow_mut().push(command);
        Task::ready(Ok(Value::Null))
    }

    fn open_thread(&self, _: &str, _: &mut App) {}
}

fn command(status: &str, extra: Value) -> Value {
    let mut item = fixture::item(
        "t",
        "c1",
        1,
        "command_execution",
        json!({"input": "cargo test", "status": status}),
    );
    if let (Some(item), Value::Object(extra)) = (item.as_object_mut(), extra) {
        item.extend(extra);
    }
    item
}

fn turn_item(value: &Value) -> TurnItem {
    serde_json::from_value(value.clone()).expect("valid turn item")
}

fn host(cx: &mut TestAppContext) -> (Rc<Fake>, Entity<RowHost>) {
    let fake = Rc::new(Fake::default());
    let backend: Rc<dyn RowBackend> = fake.clone();
    let host = cx.new(|_| RowHost::new(Some(backend), "t"));
    (fake, host)
}

fn toggle(cx: &mut TestAppContext, host: &Entity<RowHost>, item: &TurnItem) {
    host.update(cx, |host, cx| {
        host.toggle_entry("row", "c1", Some(item), cx)
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_running_command_streams_output_only_while_open(cx: &mut TestAppContext) {
    let (fake, host) = host(cx);
    let item = turn_item(&command("running", json!({})));
    assert_eq!(fake.live_subscriptions(), 0, "collapsed");

    toggle(cx, &host, &item);
    assert_eq!(fake.live_subscriptions(), 1, "open");
    fake.send(json!({"kind": "append", "text": "line 1\n", "running": true}));
    fake.send(json!({"kind": "append", "text": "line 2\n", "running": true}));
    cx.run_until_parked();
    host.read_with(cx, |host, _| {
        assert_eq!(
            host.output("c1").map(|o| o.text.as_str()),
            Some("line 1\nline 2\n")
        );
        assert_eq!(host.output_subscriptions(), 1);
    });

    toggle(cx, &host, &item);
    assert_eq!(fake.live_subscriptions(), 0, "closed again");
    host.read_with(cx, |host, _| assert_eq!(host.output_subscriptions(), 0));
}

#[gpui_kit::test]
fn a_finished_command_never_subscribes(cx: &mut TestAppContext) {
    let (fake, host) = host(cx);
    toggle(
        cx,
        &host,
        &turn_item(&command("completed", json!({"output": "ok"}))),
    );
    assert_eq!(fake.outputs.borrow().len(), 0);
    assert_eq!(fake.fetches.get(), 0);
}

#[gpui_kit::test]
fn an_omitted_body_is_fetched_once(cx: &mut TestAppContext) {
    let (fake, host) = host(cx);
    *fake.full_item.borrow_mut() = command("completed", json!({"output": "full output"}));
    let item = turn_item(&command("completed", json!({"outputOmitted": true})));

    toggle(cx, &host, &item);
    toggle(cx, &host, &item);
    toggle(cx, &host, &item);
    assert_eq!(fake.fetches.get(), 1);
    host.read_with(cx, |host, _| {
        assert!(matches!(host.detail("c1"), Some(Detail::Loaded(_))));
        let TurnItem::CommandExecution(full) = host.resolved(&item) else {
            panic!("command");
        };
        assert_eq!(full.output.as_deref(), Some("full output"));
    });
}

#[gpui_kit::test]
fn command_output_is_capped(cx: &mut TestAppContext) {
    let (_fake, host) = host(cx);
    let big = "x".repeat(300 * 1024);
    host.update(cx, |host, cx| {
        host.apply_output(
            "row",
            "c1",
            Ok::<_, String>(json!({"kind": "replace", "text": big, "running": true})),
            cx,
        );
        let output = host.output("c1").expect("output");
        assert!(output.truncated);
        assert!(output.text.len() <= 256 * 1024);
    });
}

#[gpui_kit::test]
fn an_approval_dispatches_its_decision(cx: &mut TestAppContext) {
    let (fake, host) = host(cx);
    host.update(cx, |host, cx| {
        host.respond_approval("row", "req-1", "acceptForSession", cx)
    });
    cx.run_until_parked();
    let dispatched = fake.dispatched.borrow();
    assert_eq!(dispatched.len(), 1);
    assert_eq!(dispatched[0]["type"], "runtime-request.respond");
    assert_eq!(dispatched[0]["requestId"], "req-1");
    assert_eq!(dispatched[0]["decision"], "acceptForSession");
    host.read_with(cx, |host, _| assert!(!host.is_responding("req-1")));
}
