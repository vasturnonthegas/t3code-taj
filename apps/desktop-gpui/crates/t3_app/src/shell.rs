//! Windows and app-level actions: the main window (reopened from the dock after it closes),
//! thread pop-out windows, link routing, and the menu bar's actions.

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::TitleBar;
use gpui_kit::component::input::Paste;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyWindowHandle, App, Bounds, ClipboardItem, Context, Entity, FontWeight, Global, IntoElement,
    Render, Role, SharedString, Window, WindowBounds, WindowOptions, div, px, size,
};
use serde_json::{Value, json};
use t3_chat::ChatView;
use t3_settings::Page;
use t3_shell::alerts::Alerts;
use t3_shell::link::Link;
use t3_state::{AppState, Route, ThreadId};
use t3_ui::ActivePalette as _;
use t3_ui::metrics::{TEXT_MD, TITLE_BAR_HEIGHT};

use crate::keymap::*;
use crate::root::RootView;

const MAIN_SIZE: (f32, f32) = (1280., 820.);
const POPOUT_SIZE: (f32, f32) = (820., 740.);
/// Room for the macOS traffic lights (matches `AppLayout`).
const TRAFFIC_LIGHT_INSET: f32 = 76.;

pub struct Shell {
    pub state: Entity<AppState>,
    pub alerts: Entity<Alerts>,
    /// Launched `--hidden`: windows never show or take focus (QA instances).
    pub hidden: bool,
    /// Restore and save the main window's placement.
    pub persist: bool,
    pub instance: String,
    main: Option<(AnyWindowHandle, Entity<RootView>)>,
    opening_main: bool,
    after_main: Vec<Link>,
    popouts: Vec<(ThreadId, AnyWindowHandle)>,
    last_link: Option<String>,
    activations: u32,
}

impl Global for Shell {}

impl Shell {
    pub fn new(
        state: Entity<AppState>,
        alerts: Entity<Alerts>,
        hidden: bool,
        persist: bool,
        instance: String,
    ) -> Self {
        Self {
            state,
            alerts,
            hidden,
            persist,
            instance,
            main: None,
            opening_main: false,
            after_main: Vec::new(),
            popouts: Vec::new(),
            last_link: None,
            activations: 0,
        }
    }
}

fn shell(cx: &App) -> &Shell {
    cx.global::<Shell>()
}

/// The main window and its root view, if it is open.
pub fn main_window(cx: &App) -> Option<(AnyWindowHandle, Entity<RootView>)> {
    let (window, root) = shell(cx).main.clone()?;
    cx.windows().contains(&window).then_some((window, root))
}

/// Opens the main window unless it is open; `on_open` runs once it is.
pub fn open_main(
    cx: &mut App,
    on_open: impl FnOnce(AnyWindowHandle, Entity<RootView>, &mut App) + 'static,
) {
    if let Some((window, root)) = main_window(cx) {
        on_open(window, root, cx);
        return;
    }
    if shell(cx).opening_main {
        return;
    }
    let state = shell(cx).state.clone();
    let hidden = shell(cx).hidden;
    let persist = shell(cx).persist;
    let default_size = size(px(MAIN_SIZE.0), px(MAIN_SIZE.1));
    let bounds = if persist {
        t3_shell::window_state::initial_bounds(default_size, cx)
    } else {
        WindowBounds::Windowed(Bounds::centered(None, default_size, cx))
    };
    let options = WindowOptions {
        window_bounds: Some(bounds),
        show: !hidden,
        focus: !hidden,
        ..t3_ui::layout::window_options()
    };
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        let tracker = persist
            .then(t3_shell::prefs::path)
            .flatten()
            .map(|path| cx.new(|cx| t3_shell::window_state::WindowTracker::new(path, window, cx)));
        cx.new(|cx| RootView::new(state, tracker, window, cx))
    });
    cx.global_mut::<Shell>().opening_main = true;
    cx.spawn(async move |cx| {
        let opened = opening.await;
        cx.update(|cx| {
            cx.global_mut::<Shell>().opening_main = false;
            match opened {
                Ok((window, root)) => {
                    tracing::info!("main window open");
                    cx.global_mut::<Shell>().main = Some((window, root.clone()));
                    on_open(window, root, cx);
                    let pending = std::mem::take(&mut cx.global_mut::<Shell>().after_main);
                    for link in pending {
                        route(link, cx);
                    }
                }
                Err(error) => tracing::error!("open main window: {error:#}"),
            }
        });
    })
    .detach();
}

/// Brings a window forward. Hidden (QA) instances only count the request.
pub fn activate(window: AnyWindowHandle, cx: &mut App) {
    cx.global_mut::<Shell>().activations += 1;
    if shell(cx).hidden {
        return;
    }
    cx.activate(true);
    window
        .update(cx, |_, window, _| window.activate_window())
        .ok();
}

/// Handles a `tern://` link (or a clicked notification): shows it in the main window.
/// Deferred: callers may be inside that window's own update (a key or menu action).
pub fn route(link: Link, cx: &mut App) {
    cx.defer(move |cx| route_now(link, cx));
}

fn route_now(link: Link, cx: &mut App) {
    tracing::info!(?link, "route link");
    cx.global_mut::<Shell>().last_link = Some(format!("{link:?}"));
    let Some((window, root)) = main_window(cx) else {
        cx.global_mut::<Shell>().after_main.push(link);
        open_main(cx, |_, _, _| {});
        return;
    };
    let state = shell(cx).state.clone();
    window
        .update(cx, |_, window, cx| match link {
            Link::Thread(id) => state.update(cx, |state, cx| state.navigate(Route::Thread(id), cx)),
            Link::Orchestrator => {
                state.update(cx, |state, cx| state.navigate(Route::Orchestrator, cx))
            }
            Link::Settings(page) => {
                let page = page.and_then(|slug| Page::ALL.into_iter().find(|p| p.slug() == slug));
                root.update(cx, |root, cx| root.show_settings(page, window, cx));
            }
            Link::NewThread => root.update(cx, |root, cx| root.new_thread(window, cx)),
            Link::Project(project) => {
                root.update(cx, |root, cx| root.new_thread_in(project, window, cx))
            }
        })
        .ok();
    activate(window, cx);
}

pub fn open_thread_window(thread: ThreadId, cx: &mut App) {
    let open: Vec<AnyWindowHandle> = cx.windows();
    let shell_mut = cx.global_mut::<Shell>();
    shell_mut
        .popouts
        .retain(|(_, window)| open.contains(window));
    if let Some((_, window)) = shell_mut.popouts.iter().find(|(id, _)| *id == thread) {
        let window = *window;
        activate(window, cx);
        return;
    }
    let state = shell(cx).state.clone();
    let hidden = shell(cx).hidden;
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(POPOUT_SIZE.0), px(POPOUT_SIZE.1)),
            cx,
        ))),
        show: !hidden,
        focus: !hidden,
        ..t3_ui::layout::window_options()
    };
    let opening = gpui_kit::open_window(options, cx, {
        let thread = thread.clone();
        move |window, cx| cx.new(|cx| ThreadWindow::new(state, thread, window, cx))
    });
    cx.spawn(async move |cx| match opening.await {
        Ok((window, _)) => cx.update(|cx| {
            cx.global_mut::<Shell>().popouts.push((thread, window));
            activate(window, cx);
        }),
        Err(error) => tracing::error!("open thread window: {error:#}"),
    })
    .detach();
}

fn paste_as_plain_text(window: &mut Window, cx: &mut App) {
    let Some(original) = cx.read_from_clipboard() else {
        return;
    };
    let Some(text) = original.text() else {
        return;
    };
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    window.dispatch_action(Box::new(Paste), cx);
    // Runs after the deferred Paste above.
    cx.defer(move |cx| cx.write_to_clipboard(original));
}

/// Window actions handled by whichever window has focus.
pub fn window_actions<E: InteractiveElement>(element: E) -> E {
    element
        .on_action(|_: &CloseWindow, window, _| window.remove_window())
        .on_action(|_: &Minimize, window, _| window.minimize_window())
        .on_action(|_: &Zoom, window, _| window.zoom_window())
        .on_action(|_: &ToggleFullScreen, window, _| window.toggle_fullscreen())
        .on_action(|_: &PasteAsPlainText, window, cx| paste_as_plain_text(window, cx))
}

fn on_active_window(cx: &mut App, f: impl FnOnce(&mut Window, &mut App)) {
    if let Some(window) = cx.active_window() {
        window.update(cx, |_, window, cx| f(window, cx)).ok();
    }
}

/// App-wide actions (menu bar and shortcuts), plus fallbacks for window actions when no element
/// in the key window has focus.
pub fn register_actions(cx: &mut App) {
    cx.on_action(|_: &NewThread, cx| route(Link::NewThread, cx));
    cx.on_action(|_: &OpenSettings, cx| route(Link::Settings(None), cx));
    cx.on_action(|_: &About, cx| route(Link::Settings(Some("about".into())), cx));
    cx.on_action(|_: &OpenThreadWindow, cx| {
        if let Route::Thread(id) = shell(cx).state.read(cx).route.clone() {
            open_thread_window(id, cx);
        }
    });
    cx.on_action(|action: &t3_threads::OpenInNewWindow, cx| {
        open_thread_window(ThreadId(action.thread_id.clone()), cx)
    });
    cx.on_action(|_: &ToggleNotifications, cx| {
        let alerts = shell(cx).alerts.clone();
        let enabled = !alerts.read(cx).enabled();
        alerts.update(cx, |alerts, cx| alerts.set_enabled(enabled, cx));
        cx.set_menus(crate::menus::menus(enabled));
    });
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &CloseWindow, cx| on_active_window(cx, |window, _| window.remove_window()));
    cx.on_action(|_: &Minimize, cx| on_active_window(cx, |window, _| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| on_active_window(cx, |window, _| window.zoom_window()));
    cx.on_action(|_: &ToggleFullScreen, cx| {
        on_active_window(cx, |window, _| window.toggle_fullscreen())
    });
}

/// `t3-drive state` → `/app/shell`.
pub fn to_json(cx: &App) -> Value {
    let shell = shell(cx);
    let open = cx.windows();
    let threads = &shell.state.read(cx).threads;
    let popouts: Vec<Value> = shell
        .popouts
        .iter()
        .filter(|(_, window)| open.contains(window))
        .map(|(id, window)| {
            let title = threads
                .iter()
                .find(|t| t.id == *id)
                .map(|t| t.title.clone());
            json!({"threadId": id.0, "windowId": window.window_id().as_u64(), "title": title})
        })
        .collect();
    json!({
        "instance": shell.instance,
        "windows": open.len(),
        "mainOpen": main_window(cx).is_some(),
        "popouts": popouts,
        "lastLink": shell.last_link,
        "activations": shell.activations,
        "menus": crate::menus::installed(cx),
        "keymap": crate::keymap::to_json(),
        "alerts": shell.alerts.read(cx).to_json(cx),
    })
}

/// A second window that shows one thread.
pub struct ThreadWindow {
    state: Entity<AppState>,
    thread: ThreadId,
    chat: Entity<ChatView>,
    title: SharedString,
}

impl ThreadWindow {
    fn new(
        state: Entity<AppState>,
        thread: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let chat = cx.new(|cx| ChatView::fixed(state.clone(), thread.clone(), window, cx));
        let composer = chat.read(cx).composer.clone();
        composer.update(cx, |composer, cx| composer.focus(window, cx));
        cx.observe_in(&state, window, |this, _, window, cx| {
            this.sync_title(window, cx)
        })
        .detach();
        let mut this = Self {
            state,
            thread,
            chat,
            title: SharedString::default(),
        };
        this.sync_title(window, cx);
        this
    }

    fn sync_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title: SharedString = self
            .state
            .read(cx)
            .threads
            .iter()
            .find(|thread| thread.id == self.thread)
            .map_or_else(|| "Thread".into(), |thread| thread.title.clone().into());
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
            cx.notify();
        }
    }
}

impl Render for ThreadWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.palette();
        let root = div()
            .id("popout.root")
            .accessibility_id("popout.root")
            .role(Role::Group)
            .aria_label(self.title.clone())
            .size_full()
            .flex()
            .flex_col()
            .bg(p.canvas)
            .text_color(p.text)
            .child(
                TitleBar::new()
                    .h(TITLE_BAR_HEIGHT)
                    .pl(px(TRAFFIC_LIGHT_INSET))
                    .pr_3()
                    .bg(p.canvas)
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .id("popout.title")
                            .accessibility_id("popout.title")
                            .role(Role::Heading)
                            .aria_label(self.title.clone())
                            .min_w_0()
                            .truncate()
                            .text_size(TEXT_MD)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.title.clone())
                            .test_support(),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.chat.clone()))
            .test_support();
        window_actions(root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;
    use serde_json::json;
    use t3_state::apply_shell_item;

    const THREAD: &str = "thr-1";

    fn boot(cx: &mut TestAppContext) -> Entity<AppState> {
        cx.update(|cx| {
            crate::init_crates(cx);
            crate::keymap::bind(cx);
            register_actions(cx);
            t3_shell::set_router(route, cx);
        });
        let state = cx.update(t3_state::new_app_state);
        state.update(cx, |state, cx| {
            let snapshot = json!({"kind": "snapshot", "snapshot": {
                "snapshotSequence": 1, "archivedThreads": [],
                "projects": [{"id": "p1", "title": "Demo", "workspaceRoot": "/tmp/demo"}],
                "threads": [{
                    "id": THREAD, "projectId": "p1", "title": "Fix the build", "status": "idle",
                    "latestRunId": null, "pendingRuntimeRequest": null,
                    "hasActionableProposedPlan": false, "interactionMode": "default",
                    "createdAt": "2026-12-09T10:00:00.000Z", "updatedAt": "2026-12-09T10:00:00.000Z",
                    "latestUserMessageAt": null, "lineage": {"rootThreadId": THREAD},
                    "archivedAt": null, "settledOverride": null, "settledAt": null, "deletedAt": null,
                }],
            }});
            apply_shell_item(&mut state.projects, &mut state.threads, &snapshot);
            cx.notify();
        });
        let alerts = cx.new(|cx| Alerts::new(state.clone(), false, cx));
        cx.update(|cx| {
            cx.set_global(Shell::new(
                state.clone(),
                alerts,
                true,
                false,
                "test".into(),
            ));
            open_main(cx, |_, _, _| {});
        });
        cx.run_until_parked();
        state
    }

    fn route_of(cx: &mut TestAppContext, state: &Entity<AppState>) -> Route {
        cx.update(|cx| state.read(cx).route.clone())
    }

    #[gpui_kit::test]
    fn links_route_the_main_window(cx: &mut TestAppContext) {
        let state = boot(cx);
        assert!(cx.update(|cx| main_window(cx).is_some()));
        cx.update(|cx| t3_shell::open_url(&format!("tern://thread/{THREAD}"), cx));
        cx.run_until_parked();
        assert_eq!(route_of(cx, &state), Route::Thread(ThreadId(THREAD.into())));
        cx.update(|cx| t3_shell::open_url("tern://orchestrator", cx));
        cx.run_until_parked();
        assert_eq!(route_of(cx, &state), Route::Orchestrator);
        cx.update(|cx| t3_shell::open_url("tern://settings/about", cx));
        cx.run_until_parked();
        assert_eq!(route_of(cx, &state), Route::Settings);
        cx.update(|cx| cx.dispatch_action(&NewThread));
        cx.run_until_parked();
        assert_eq!(route_of(cx, &state), Route::Empty);
    }

    #[gpui_kit::test]
    fn a_closed_main_window_reopens_for_a_link(cx: &mut TestAppContext) {
        let state = boot(cx);
        let (window, _) = cx.update(|cx| main_window(cx)).unwrap();
        cx.update_window(window, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        assert!(cx.update(|cx| main_window(cx).is_none()));
        cx.update(|cx| t3_shell::open_url(&format!("tern://thread/{THREAD}"), cx));
        cx.run_until_parked();
        assert!(cx.update(|cx| main_window(cx).is_some()));
        assert_eq!(route_of(cx, &state), Route::Thread(ThreadId(THREAD.into())));
    }

    #[gpui_kit::test]
    fn pop_out_shows_its_thread_whatever_the_route(cx: &mut TestAppContext) {
        let state = boot(cx);
        cx.update(|cx| {
            cx.dispatch_action(&t3_threads::OpenInNewWindow {
                thread_id: THREAD.into(),
            })
        });
        cx.run_until_parked();
        let popouts = cx.update(|cx| shell(cx).popouts.clone());
        assert_eq!(popouts.len(), 1);
        assert_eq!(route_of(cx, &state), Route::Empty);
        let (_, window) = popouts[0].clone();
        cx.update_window(window, |view, window, cx| {
            window.draw(cx).clear(cx);
            let popout = view
                .downcast::<gpui_kit::base::Root>()
                .ok()
                .and_then(|root| root.read(cx).view().clone().downcast::<ThreadWindow>().ok())
                .expect("pop-out root view");
            let popout = popout.read(cx);
            assert_eq!(popout.title.as_ref(), "Fix the build");
            let open = popout.chat.read(cx).timeline.read(cx).thread().cloned();
            assert_eq!(open, Some(ThreadId(THREAD.into())));
        })
        .unwrap();
        // Asking again focuses the same window.
        cx.update(|cx| {
            cx.dispatch_action(&t3_threads::OpenInNewWindow {
                thread_id: THREAD.into(),
            })
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| shell(cx).popouts.len()), 1);
    }

    #[gpui_kit::test]
    fn paste_as_plain_text_pastes_text_and_keeps_the_clipboard(cx: &mut TestAppContext) {
        boot(cx);
        cx.update(|cx| cx.dispatch_action(&NewThread));
        cx.run_until_parked();
        let (window, root) = cx.update(|cx| main_window(cx)).unwrap();
        let original = ClipboardItem::new_string_with_json_metadata("pasted words".into(), "rich");
        cx.update(|cx| cx.write_to_clipboard(original.clone()));
        cx.update_window(window, |_, window, cx| {
            window.draw(cx).clear(cx);
            window.dispatch_keystroke(gpui_kit::Keystroke::parse("cmd-shift-v").unwrap(), cx);
        })
        .unwrap();
        cx.run_until_parked();
        let text = cx.update(|cx| root.read(cx).new_composer_text(cx));
        assert_eq!(text, "pasted words");
        assert_eq!(cx.update(|cx| cx.read_from_clipboard()), Some(original));
    }
}
