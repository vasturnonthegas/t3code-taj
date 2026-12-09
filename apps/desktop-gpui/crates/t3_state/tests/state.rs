use gpui_kit::TestAppContext;
use serde_json::json;
use t3_state::{ConnectionStatus, Route, ThreadId};

#[gpui_kit::test]
fn disconnected_state_reports_idle_and_refuses_commands(cx: &mut TestAppContext) {
    let state = cx.update(t3_state::new_app_state);
    let dispatched = state.update(cx, |state, cx| {
        state.navigate(Route::Thread(ThreadId("t1".into())), cx);
        assert!(state.open_thread(ThreadId("t1".into())).is_none());
        state.dispatch(json!({"type": "thread.pin"}), cx)
    });
    assert_eq!(cx.foreground_executor().block_test(dispatched), Err(t3_client::Error::Closed));
    cx.update(|cx| {
        let state = state.read(cx);
        assert_eq!(state.connection, ConnectionStatus::Idle);
        assert_eq!(
            state.to_json(),
            json!({
                "connection": {"status": "idle"},
                "route": {"kind": "thread", "threadId": "t1"},
                "projectCount": 0,
                "threadCount": 0,
                "serverConfigLoaded": false,
            })
        );
    });
}
