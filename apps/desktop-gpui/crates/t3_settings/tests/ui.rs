//! T1 tests for the settings shell: simulated platform, no server. Writes fail with "not
//! connected", which exercises the optimistic rollback path.

use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext, base::Root, px, size};
use serde_json::{Value, json};
use t3_settings::fields::{self, Control, Page};
use t3_settings::{OrchestratorPhase, SettingsView};
use t3_state::{AppState, Route};

fn settings_json() -> Value {
    json!({
        "enableProviderUpdateChecks": true,
        "continueThreadsAfterServerUpdate": true,
        "keepAwakeWhileAgentsWork": true,
        "defaultRuntimeMode": "full-access",
        "ghqCloneLayout": false,
        "responseStreamingMode": "paragraph",
        "autoResumeLimitedThreads": false,
        "snoozeLimitedThreads": false,
        "sidebarAutoSettleOnMerge": true,
        "sidebarAutoSettleAfterDays": 7,
        "sidebarAutoSettleKeepPullRequests": false,
        "orchestrator": {"threadId": null, "workerModelSelection": null},
        "providerInstances": {},
    })
}

fn config_json() -> Value {
    json!({"providers": [
        {"instanceId": "claude", "driver": "claudeAgent", "displayName": "Claude", "enabled": true,
         "installed": true, "version": "2.1.0", "status": "ready",
         "auth": {"status": "authenticated", "email": "me@example.com"},
         "models": [{"slug": "sonnet", "name": "Sonnet", "isDefault": true}]},
        {"instanceId": "replay", "driver": "devReplay", "displayName": "Replay", "enabled": true,
         "installed": true, "version": null, "status": "ready", "auth": {"status": "unknown"},
         "models": [{"slug": "showcase", "name": "Showcase"}]},
    ]})
}

fn open(cx: &mut TestAppContext) -> (Entity<AppState>, Entity<SettingsView>, AnyWindowHandle) {
    cx.update(t3_ui::init);
    let state = cx.update(t3_state::new_app_state);
    let mut view = None;
    let handle = cx.open_window(size(px(1100.), px(900.)), |window, cx| {
        let settings = cx.new(|cx| {
            let mut settings = SettingsView::new(state.clone(), window, cx);
            settings.set_appearance_file(None);
            settings
        });
        view = Some(settings.clone());
        Root::new(settings, window, cx)
    });
    let view = view.unwrap();
    state.update(cx, |state, cx| {
        state.server_config = Some(config_json());
        cx.notify();
    });
    view.update(cx, |view, cx| view.apply_settings(settings_json(), cx));
    (state, view, handle.into())
}

fn frame(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    f: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App),
) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
    })
    .unwrap();
}

fn setting(cx: &mut TestAppContext, view: &Entity<SettingsView>, key: &str) -> Value {
    cx.update(|cx| view.read(cx).settings().unwrap()[key].clone())
}

#[gpui_kit::test]
fn descriptor_table_renders_every_field(cx: &mut TestAppContext) {
    let (_, _, handle) = open(cx);
    for page in [Page::General, Page::Appearance, Page::Chat] {
        frame(cx, handle, |window, cx| {
            window.click(format!("settings.nav.{}", page.slug()), cx)
        });
        frame(cx, handle, |window, _| {
            assert!(
                window
                    .try_find(format!("settings.page.{}", page.slug()))
                    .is_some()
            );
            for field in fields::page_fields(page) {
                let id = field.id();
                match field.control {
                    Control::Choice(choices) => {
                        for choice in choices {
                            let id = format!("{id}.{}", choice.value);
                            assert!(window.try_find(id.clone()).is_some(), "{id}");
                        }
                    }
                    Control::OptionalNumber { .. } => {
                        assert!(window.try_find(id.clone()).is_some(), "{id}");
                        assert!(window.try_find(format!("{id}.inc")).is_some(), "{id}.inc");
                    }
                    Control::Toggle => assert!(window.try_find(id.clone()).is_some(), "{id}"),
                }
            }
        });
    }
}

#[gpui_kit::test]
fn search_filters_rows_across_pages(cx: &mut TestAppContext) {
    let (_, view, handle) = open(cx);
    frame(cx, handle, |window, cx| {
        assert!(
            window
                .try_find("settings.field.keepAwakeWhileAgentsWork")
                .is_some()
        );
        window.click("settings.search", cx);
        window.input("snooze", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("settings.results").is_some());
        assert!(
            window
                .try_find("settings.field.snoozeLimitedThreads")
                .is_some()
        );
        assert!(
            window
                .try_find("settings.field.keepAwakeWhileAgentsWork")
                .is_none()
        );
        window.click("settings.nav.chat", cx);
    });
    frame(cx, handle, |window, _| {
        assert!(window.try_find("settings.results").is_none());
        assert!(
            window
                .try_find("settings.field.responseStreamingMode.turn")
                .is_some()
        );
    });
    assert_eq!(cx.update(|cx| view.read(cx).page()), Page::Chat);
}

#[gpui_kit::test]
fn failed_write_is_optimistic_then_rolls_back(cx: &mut TestAppContext) {
    let (_, view, handle) = open(cx);
    frame(cx, handle, |window, cx| {
        window.click("settings.field.keepAwakeWhileAgentsWork", cx)
    });
    assert_eq!(setting(cx, &view, "keepAwakeWhileAgentsWork"), json!(false));
    cx.run_until_parked();
    assert_eq!(setting(cx, &view, "keepAwakeWhileAgentsWork"), json!(true));
    let error = cx.update(|cx| view.read(cx).error().map(str::to_owned));
    assert_eq!(
        error.as_deref(),
        Some(
            "Could not save \u{201c}Keep awake while agents work\u{201d}: Not connected to a server."
        )
    );
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("settings.error").is_some());
        window.click("settings.nav.chat", cx);
    });
    frame(cx, handle, |window, cx| {
        window.click("settings.field.sidebarAutoSettleAfterDays.inc", cx)
    });
    assert_eq!(setting(cx, &view, "sidebarAutoSettleAfterDays"), json!(8));
    frame(cx, handle, |window, cx| {
        window.click("settings.field.sidebarAutoSettleAfterDays", cx)
    });
    assert_eq!(
        setting(cx, &view, "sidebarAutoSettleAfterDays"),
        Value::Null
    );
    cx.run_until_parked();
    assert_eq!(setting(cx, &view, "sidebarAutoSettleAfterDays"), json!(7));
}

#[gpui_kit::test]
fn orchestrator_page_states(cx: &mut TestAppContext) {
    let (state, view, handle) = open(cx);
    let phase = |cx: &mut TestAppContext| cx.update(|cx| view.read(cx).orchestrator_phase());
    frame(cx, handle, |window, cx| {
        window.click("settings.nav.orchestrator", cx)
    });
    assert_eq!(phase(cx), OrchestratorPhase::None);
    frame(cx, handle, |window, cx| {
        assert!(
            window
                .try_find("settings.orchestrator.host.claude")
                .is_some()
        );
        assert!(
            window
                .try_find("settings.orchestrator.host.replay")
                .is_none()
        );
        assert!(
            window
                .try_find("settings.orchestrator.mode.full-access")
                .is_some()
        );
        window.click("settings.orchestrator.create", cx);
    });
    assert_eq!(phase(cx), OrchestratorPhase::Creating);
    cx.run_until_parked();
    assert_eq!(
        phase(cx),
        OrchestratorPhase::Error("Not connected to a server.".into())
    );
    frame(cx, handle, |window, _| {
        assert!(window.try_find("settings.orchestrator.error").is_some());
    });

    view.update(cx, |view, cx| {
        let mut settings = settings_json();
        settings["orchestrator"]["threadId"] = json!("orchestrator:1");
        view.apply_settings(settings, cx);
    });
    frame(cx, handle, |window, cx| {
        window.click("settings.orchestrator.error.dismiss", cx)
    });
    assert_eq!(
        phase(cx),
        OrchestratorPhase::Exists("orchestrator:1".into())
    );
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("settings.orchestrator.create").is_none());
        window.click("settings.orchestrator.open", cx);
    });
    assert_eq!(
        cx.update(|cx| state.read(cx).route.clone()),
        Route::Orchestrator
    );

    frame(cx, handle, |window, cx| {
        window.click("settings.orchestrator.worker.choose", cx)
    });
    frame(cx, handle, |window, cx| {
        window.click("settings.orchestrator.worker.option.claude.sonnet", cx)
    });
    let worker = cx.update(|cx| view.read(cx).settings().unwrap()["orchestrator"].clone());
    assert_eq!(
        worker,
        json!({"threadId": "orchestrator:1",
            "workerModelSelection": {"instanceId": "claude", "model": "sonnet"}})
    );
    cx.run_until_parked();
    assert_eq!(
        setting(cx, &view, "orchestrator")["workerModelSelection"],
        Value::Null
    );
}

#[gpui_kit::test]
fn theme_choice_applies_and_saves(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("appearance.json");
    let (_, view, handle) = open(cx);
    view.update(cx, |view, _| view.set_appearance_file(Some(path.clone())));
    frame(cx, handle, |window, cx| {
        window.click("settings.nav.appearance", cx)
    });
    frame(cx, handle, |window, cx| {
        window.click("settings.field.theme.dark", cx)
    });
    assert_eq!(
        cx.update(|cx| t3_ui::theme_mode(cx)),
        t3_ui::ThemeMode::Dark
    );
    cx.run_until_parked();
    assert_eq!(
        t3_settings::appearance::load(&path),
        Some(t3_ui::ThemeMode::Dark)
    );
}

#[gpui_kit::test]
fn providers_list_and_detail(cx: &mut TestAppContext) {
    let (_, _, handle) = open(cx);
    frame(cx, handle, |window, cx| {
        window.click("settings.nav.providers", cx)
    });
    frame(cx, handle, |window, cx| {
        assert!(
            window
                .try_find("settings.providers.enabled.claude")
                .is_some()
        );
        assert!(window.try_find("settings.providers.row.replay").is_some());
        window.click("settings.providers.row.claude", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(
            window
                .try_find("settings.providers.default.sonnet")
                .is_some()
        );
        window.click("settings.providers.back", cx);
    });
    frame(cx, handle, |window, _| {
        assert!(window.try_find("settings.providers.row.claude").is_some());
    });
}

/// Settings the server pushes into `AppState::server_config` replace the view's copy.
#[gpui_kit::test]
fn server_push_replaces_settings(cx: &mut TestAppContext) {
    let (state, view, _) = open(cx);
    let mut pushed = settings_json();
    pushed["snoozeLimitedThreads"] = json!(true);
    state.update(cx, |state, cx| {
        let mut config = config_json();
        config["settings"] = pushed;
        state.server_config = Some(config);
        cx.notify();
    });
    assert_eq!(setting(cx, &view, "snoozeLimitedThreads"), json!(true));
}

#[gpui_kit::test]
fn open_key_and_escape_return_to_the_thread(cx: &mut TestAppContext) {
    let (state, _, handle) = open(cx);
    cx.update(|cx| {
        t3_settings::init(cx);
        // The app keymap owns `cmd-,`; bind it here the same way.
        cx.bind_keys([gpui_kit::KeyBinding::new(
            t3_settings::OPEN_KEYS,
            t3_settings::OpenSettings,
            None,
        )]);
    });
    let thread = Route::Thread(t3_state::ThreadId("thread-1".into()));
    state.update(cx, |state, cx| state.navigate(thread.clone(), cx));
    cx.run_until_parked();

    cx.simulate_keystrokes(handle, t3_settings::OPEN_KEYS);
    assert_eq!(
        cx.update(|cx| state.read(cx).route.clone()),
        Route::Settings
    );
    cx.simulate_keystrokes(handle, t3_settings::CLOSE_KEYS);
    assert_eq!(cx.update(|cx| state.read(cx).route.clone()), thread);
}
