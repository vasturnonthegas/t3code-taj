//! Debug-only in-app automation driver for Tern (port of the R9 prototype).
//!
//! One JSON object per request, one per response, over loopback TCP (`127.0.0.1:<port>`,
//! newline-delimited) or a file spool (`<dir>/spool/<id>.req.json` -> `<id>.res.json`).
//! Unix sockets are not offered: a sandboxed agent shell cannot `connect()` to them.
//!
//! Every command runs on the GPUI main thread through `window.update`, so input goes through
//! `Window::dispatch_event` / `Window::dispatch_keystroke` exactly like platform input.

use anyhow::{Context as _, Result, anyhow, bail};
use gpui_kit::{
    Action, AnyWindowHandle, App, AsyncApp, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, OwnedMenuItem, Pixels, PlatformInput, Point, ScrollDelta,
    ScrollEvent, ScrollSource, TouchPhase, Window, point, px,
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

pub struct Config {
    pub dir: PathBuf,
    pub tcp_port: Option<u16>,
    pub instance: String,
}

pub type StateFn = Box<dyn Fn(&mut App) -> Value>;

type Request = (Value, mpsc::Sender<Value>);

pub fn start(window: AnyWindowHandle, config: Config, state: StateFn, cx: &mut App) {
    let (sender, receiver) = async_channel::unbounded::<Request>();
    let dir = config.dir.clone();
    std::fs::create_dir_all(dir.join("spool")).ok();
    std::fs::create_dir_all(dir.join("shots")).ok();

    let mut endpoint = json!({
        "pid": std::process::id(),
        "instance": config.instance,
        "dir": dir,
        "spool": dir.join("spool"),
    });

    // TCP on loopback.
    if let Some(port) = config.tcp_port {
        match std::net::TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => {
                endpoint["tcp_port"] = json!(listener.local_addr().map(|a| a.port()).unwrap_or(0));
                let sender = sender.clone();
                std::thread::spawn(move || {
                    for stream in listener.incoming().flatten() {
                        let sender = sender.clone();
                        std::thread::spawn(move || {
                            let Ok(reader) = stream.try_clone() else {
                                return;
                            };
                            serve_lines(BufReader::new(reader), stream, sender);
                        });
                    }
                });
            }
            Err(error) => endpoint["tcp_error"] = json!(error.to_string()),
        }
    }

    // File spool: works wherever both sides can read and write `<dir>/spool`.
    {
        let spool = dir.join("spool");
        let sender = sender.clone();
        std::thread::spawn(move || {
            loop {
                let mut requests: Vec<PathBuf> = std::fs::read_dir(&spool)
                    .map(|entries| {
                        entries
                            .flatten()
                            .map(|entry| entry.path())
                            .filter(|path| {
                                path.file_name()
                                    .and_then(|name| name.to_str())
                                    .is_some_and(|name| name.ends_with(".req.json"))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                requests.sort();
                for path in requests {
                    let Ok(body) = std::fs::read_to_string(&path) else {
                        continue;
                    };
                    std::fs::remove_file(&path).ok();
                    let response = match serde_json::from_str::<Value>(&body) {
                        Ok(request) => roundtrip(&sender, request),
                        Err(error) => json!({"ok": false, "error": format!("bad json: {error}")}),
                    };
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("x.req.json");
                    let stem = name.trim_end_matches(".req.json");
                    let tmp = spool.join(format!("{stem}.res.tmp"));
                    if std::fs::write(&tmp, response.to_string()).is_ok() {
                        std::fs::rename(&tmp, spool.join(format!("{stem}.res.json"))).ok();
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
    }

    // Window facts the OS-level route needs (CGWindowID for `screencapture -l`).
    if let Ok(info) = window.update(cx, |_, window, _| ax::os_window(window)) {
        endpoint["os_window"] = info.unwrap_or_else(|error| json!({"error": error.to_string()}));
    }
    let endpoint_path = dir.join("endpoint.json");
    let tmp = dir.join("endpoint.tmp");
    if std::fs::write(&tmp, format!("{endpoint:#}\n")).is_ok() {
        std::fs::rename(&tmp, &endpoint_path).ok();
    }
    eprintln!("[driver] ready {}", endpoint_path.display());

    let shots = dir.join("shots");
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut shot_counter = 0u32;
        while let Ok((request, reply)) = receiver.recv().await {
            let started = Instant::now();
            let cmd = request["cmd"].as_str().unwrap_or("").to_string();
            let target = cx.update(|cx| target_window(window, &request, cx));
            let result = match target {
                Err(error) => Err(error),
                Ok(target) if cmd == "wait_for" => wait_for(target, &request, &state, cx).await,
                Ok(target) => cx.update(|cx| {
                    handle(
                        target,
                        window,
                        &request,
                        &state,
                        &shots,
                        &mut shot_counter,
                        cx,
                    )
                }),
            };
            let mut response = match result {
                Ok(value) => json!({"ok": true, "result": value}),
                Err(error) => json!({"ok": false, "error": format!("{error:#}")}),
            };
            response["cmd"] = json!(cmd);
            response["ms"] =
                json!((started.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0);
            reply.send(response).ok();
            if cmd == "quit" {
                cx.update(|cx| cx.quit());
            }
        }
    })
    .detach();
}

fn roundtrip(sender: &async_channel::Sender<Request>, request: Value) -> Value {
    let (reply_sender, reply_receiver) = mpsc::channel();
    if sender.send_blocking((request, reply_sender)).is_err() {
        return json!({"ok": false, "error": "driver stopped"});
    }
    reply_receiver
        .recv_timeout(Duration::from_secs(120))
        .unwrap_or_else(|_| json!({"ok": false, "error": "driver timed out after 120s"}))
}

fn serve_lines(
    reader: impl BufRead,
    mut writer: impl Write,
    sender: async_channel::Sender<Request>,
) {
    for line in reader.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(&line) {
            Ok(request) => roundtrip(&sender, request),
            Err(error) => json!({"ok": false, "error": format!("bad json: {error}")}),
        };
        if writeln!(writer, "{response}").is_err() || writer.flush().is_err() {
            break;
        }
    }
}

/// Bring the window's rendered frame up to date with app state.
///
/// macOS stops requesting frames for windows that are fully covered, ordered out or on a
/// sleeping display, so a driver that only waited for the platform would read stale hitboxes
/// and stale pixels. `simulate_next_frame` pumps `on_next_frame` callbacks (animations);
/// `draw` lays out and paints into `rendered_frame` without presenting.
fn settle(window: &mut Window, cx: &mut App) {
    window.simulate_next_frame(cx);
    let arena = window.draw(cx);
    arena.clear(cx);
}

/// The window a request acts on: `"window": <id>` from `windows`, else the window the driver
/// started with, else (once that one closed) the first open window.
fn target_window(start: AnyWindowHandle, request: &Value, cx: &App) -> Result<AnyWindowHandle> {
    let open = cx.windows();
    if let Some(id) = request.get("window").and_then(Value::as_u64) {
        return open
            .into_iter()
            .find(|window| window.window_id().as_u64() == id)
            .ok_or_else(|| anyhow!("no open window {id}; see `windows`"));
    }
    if open.contains(&start) {
        return Ok(start);
    }
    open.into_iter()
        .next()
        .ok_or_else(|| anyhow!("no open windows"))
}

/// Menu bar items as `{path, enabled, checked}`; `enabled` is what macOS would show (an item
/// greys out when no handler is on the target window's focus path).
fn menu_items(
    window_handle: AnyWindowHandle,
    cx: &mut App,
) -> Result<Vec<(Value, Box<dyn Action>)>> {
    fn walk(prefix: &str, items: &[OwnedMenuItem], out: &mut Vec<(String, bool, Box<dyn Action>)>) {
        for item in items {
            match item {
                OwnedMenuItem::Submenu(menu) => {
                    walk(&format!("{prefix}{}/", menu.name), &menu.items, out)
                }
                OwnedMenuItem::Action {
                    name,
                    action,
                    checked,
                    ..
                } => out.push((format!("{prefix}{name}"), *checked, action.boxed_clone())),
                OwnedMenuItem::Separator | OwnedMenuItem::SystemMenu(_) => {}
            }
        }
    }
    let mut flat = Vec::new();
    for menu in cx.get_menus().unwrap_or_default() {
        walk(&format!("{}/", menu.name), &menu.items, &mut flat);
    }
    window_handle.update(cx, |_, window, cx| {
        settle(window, cx);
        flat.into_iter()
            .map(|(path, checked, action)| {
                let enabled = window.is_action_available(action.as_ref(), cx);
                (json!({"path": path, "enabled": enabled, "checked": checked, "action": action.name()}), action)
            })
            .collect()
    })
}

fn handle(
    window_handle: AnyWindowHandle,
    start: AnyWindowHandle,
    request: &Value,
    state: &StateFn,
    shots: &Path,
    shot_counter: &mut u32,
    cx: &mut App,
) -> Result<Value> {
    let cmd = request["cmd"].as_str().unwrap_or("");
    let do_settle = request["settle"].as_bool().unwrap_or(true);
    match cmd {
        "ping" => Ok(json!({"pid": std::process::id()})),
        "windows" => {
            let active = cx.active_window();
            let windows = cx
                .windows()
                .into_iter()
                .filter_map(|handle| {
                    handle
                        .update(cx, |_, window, _| {
                            json!({
                                "id": handle.window_id().as_u64(),
                                "title": window.window_title(),
                                "start": handle == start,
                                "active": Some(handle) == active,
                                "bounds": format!("{:?}", window.bounds()),
                            })
                        })
                        .ok()
                })
                .collect::<Vec<_>>();
            Ok(json!({"windows": windows}))
        }
        // Lists the menu bar, or with `"path": "File/New Thread"` performs that item on the
        // target window as a menu click would.
        "menu" => {
            let items = menu_items(window_handle, cx)?;
            let Some(path) = request["path"].as_str() else {
                return Ok(
                    json!({"items": items.into_iter().map(|(item, _)| item).collect::<Vec<_>>()}),
                );
            };
            let (item, action) = items
                .into_iter()
                .find(|(item, _)| item["path"] == path)
                .ok_or_else(|| anyhow!("no menu item {path:?}"))?;
            if item["enabled"] != json!(true) {
                bail!("menu item {path:?} is greyed out");
            }
            window_handle.update(cx, |_, window, cx| window.dispatch_action(action, cx))?;
            Ok(item)
        }
        "quit" => Ok(json!({"quitting": true})),
        "state" => {
            let app_state = state(cx);
            let os_window = window_handle
                .update(cx, |_, window, _| ax::os_window(window))?
                .unwrap_or_else(|error| json!({"error": error.to_string()}));
            let gpui_window = cx.debug_state()["windows"]
                .as_array()
                .and_then(|windows| windows.first().cloned())
                .unwrap_or(Value::Null);
            Ok(json!({
                "app": app_state,
                "os_window": os_window,
                "gpui_window": {
                    "visibility": gpui_window["visibility"],
                    "active": gpui_window["active"],
                    "hovered": gpui_window["hovered"],
                    "frame": gpui_window["frame"],
                    "viewport_size": gpui_window["viewport_size"],
                    "scale_factor": gpui_window["scale_factor"],
                    "mouse_position": gpui_window["mouse_position"],
                },
            }))
        }
        "screenshot" => {
            *shot_counter += 1;
            let path = match request["path"].as_str() {
                Some(path) => PathBuf::from(path),
                None => shots.join(format!("shot-{:04}.png", *shot_counter)),
            };
            window_handle.update(cx, |_, window, cx| -> Result<Value> {
                let settle_started = Instant::now();
                if do_settle {
                    settle(window, cx);
                }
                let settle_ms = settle_started.elapsed().as_secs_f64() * 1000.0;
                let render_started = Instant::now();
                let image = window.render_to_image()?;
                let render_ms = render_started.elapsed().as_secs_f64() * 1000.0;
                let mut hash: u64 = 0xcbf29ce484222325;
                for byte in image.as_raw() {
                    hash = (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
                }
                let encode_started = Instant::now();
                image.save(&path).with_context(|| format!("writing {}", path.display()))?;
                Ok(json!({
                    "path": path,
                    "width": image.width(),
                    "height": image.height(),
                    "scale": window.scale_factor(),
                    "hash": format!("{hash:016x}"),
                    "settle_ms": (settle_ms * 100.0).round() / 100.0,
                    "render_ms": (render_ms * 100.0).round() / 100.0,
                    "encode_ms": (encode_started.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0,
                }))
            })?
        }
        "resize" => {
            let dimension = |key: &str| {
                request[key]
                    .as_f64()
                    .map(|value| gpui_kit::px(value as f32))
                    .ok_or_else(|| anyhow!("resize needs numeric width and height"))
            };
            let size = gpui_kit::size(dimension("width")?, dimension("height")?);
            window_handle.update(cx, |_, window, _| window.resize(size))?;
            Ok(json!({"width": f32::from(size.width), "height": f32::from(size.height)}))
        }
        "tree" => window_handle.update(cx, |_, window, cx| -> Result<Value> {
            let nodes = ax::tree(window, cx)?;
            Ok(json!({
                "count": nodes.len(),
                "nodes": nodes.iter().map(ax::Node::to_json).collect::<Vec<_>>(),
            }))
        })?,
        "tree_debug" => window_handle.update(cx, |_, window, cx| -> Result<Value> {
            // GPUI's own dump of the last AccessKit TreeUpdate (roles, labels, element ids,
            // source locations in debug builds; no bounds).
            ax::activate(window, cx)?;
            let text = window
                .debug_a11y_tree_json()
                .ok_or_else(|| anyhow!("no accessibility tree captured yet"))?;
            Ok(serde_json::from_str(&text)?)
        })?,
        "click" | "hover" | "scroll" | "press" => {
            window_handle.update(cx, |_, window, cx| -> Result<Value> {
                if do_settle {
                    settle(window, cx);
                }
                let (position, target) = resolve_target(request, window, cx)?;
                let modifiers = parse_modifiers(request, cx)?;
                match cmd {
                    "hover" => {
                        window.dispatch_event(
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position,
                                pressed_button: None,
                                modifiers,
                            }),
                            cx,
                        );
                    }
                    "click" => {
                        let button = match request["button"].as_str().unwrap_or("left") {
                            "left" => MouseButton::Left,
                            "right" => MouseButton::Right,
                            "middle" => MouseButton::Middle,
                            other => bail!("unknown button {other:?}"),
                        };
                        let count = request["count"].as_u64().unwrap_or(1).max(1) as usize;
                        window.dispatch_event(
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position,
                                pressed_button: None,
                                modifiers,
                            }),
                            cx,
                        );
                        for click_count in 1..=count {
                            window.dispatch_event(
                                PlatformInput::MouseDown(MouseDownEvent {
                                    button,
                                    position,
                                    modifiers,
                                    click_count,
                                    first_mouse: false,
                                }),
                                cx,
                            );
                            window.dispatch_event(
                                PlatformInput::MouseUp(MouseUpEvent {
                                    button,
                                    position,
                                    modifiers,
                                    click_count,
                                }),
                                cx,
                            );
                        }
                    }
                    "scroll" => {
                        let dx = request["dx"].as_f64().unwrap_or(0.0) as f32;
                        let dy = request["dy"].as_f64().unwrap_or(0.0) as f32;
                        window.dispatch_event(
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position,
                                pressed_button: None,
                                modifiers,
                            }),
                            cx,
                        );
                        window.dispatch_event(
                            PlatformInput::Scroll(ScrollEvent {
                                position,
                                delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
                                modifiers,
                                touch_phase: TouchPhase::Moved,
                                source: ScrollSource::Pointer,
                            }),
                            cx,
                        );
                    }
                    // Semantic press through the accessibility action, no pointer involved.
                    "press" => {
                        let node = target
                            .as_ref()
                            .ok_or_else(|| anyhow!("press needs --id, --label or --ref"))?;
                        if !ax::perform_press(node) {
                            bail!("element refused accessibilityPerformPress");
                        }
                    }
                    _ => unreachable!(),
                }
                Ok(json!({
                    "x": f32::from(position.x),
                    "y": f32::from(position.y),
                    "target": target.as_ref().map(ax::Node::to_json),
                }))
            })?
        }
        "drag" => window_handle.update(cx, |_, window, cx| -> Result<Value> {
            if do_settle {
                settle(window, cx);
            }
            let from = xy(&request["from"])?;
            let to = xy(&request["to"])?;
            let steps = request["steps"].as_u64().unwrap_or(8).max(1);
            let modifiers = parse_modifiers(request, cx)?;
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: from,
                    pressed_button: None,
                    modifiers,
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: from,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            for step in 1..=steps {
                let t = step as f32 / steps as f32;
                let position = point(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        pressed_button: Some(MouseButton::Left),
                        modifiers,
                    }),
                    cx,
                );
                settle(window, cx);
            }
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: to,
                    modifiers,
                    click_count: 1,
                }),
                cx,
            );
            Ok(json!({"steps": steps}))
        })?,
        "key" => {
            let keys = request["keys"]
                .as_str()
                .ok_or_else(|| anyhow!("key needs \"keys\", e.g. \"cmd-a\" or \"up up enter\""))?
                .to_string();
            let os = cx.platform_info().os;
            window_handle.update(cx, |_, window, cx| -> Result<Value> {
                let mut handled = Vec::new();
                for source in keys.split_whitespace() {
                    if do_settle {
                        settle(window, cx);
                    }
                    let keystroke = Keystroke::parse_with_os(source, os)
                        .map_err(|error| anyhow!("bad keystroke {source:?}: {error}"))?;
                    handled.push(window.dispatch_keystroke(keystroke, cx));
                }
                Ok(json!({"handled": handled}))
            })?
        }
        "type" => {
            let text = request["text"]
                .as_str()
                .ok_or_else(|| anyhow!("type needs \"text\""))?
                .to_string();
            window_handle.update(cx, |_, window, cx| -> Result<Value> {
                if do_settle {
                    settle(window, cx);
                }
                let mut handled = 0;
                for character in text.chars() {
                    let key = match character {
                        ' ' => "space".to_string(),
                        '\n' => "enter".to_string(),
                        '\t' => "tab".to_string(),
                        other => other.to_lowercase().to_string(),
                    };
                    let keystroke = Keystroke {
                        modifiers: Modifiers {
                            shift: character.is_uppercase(),
                            ..Modifiers::default()
                        },
                        key,
                        key_char: (character != '\n' && character != '\t')
                            .then(|| character.to_string()),
                    };
                    if window.dispatch_keystroke(keystroke, cx) {
                        handled += 1;
                    }
                }
                Ok(json!({"chars": text.chars().count(), "handled": handled}))
            })?
        }
        // Lab-only: change how the OS presents this process's own window, from inside the
        // process, so occlusion experiments need no AppleScript and touch nothing else.
        "os_window" => window_handle.update(cx, |_, window, _| -> Result<Value> {
            ax::os_window_command(window, request)?;
            ax::os_window(window)
        })?,
        other => bail!(
            "unknown cmd {other:?}; known: ping windows menu state screenshot tree tree_debug \
             click hover scroll press drag key type wait_for os_window quit"
        ),
    }
}

/// Polls on the main thread (never blocks it) until a condition holds.
/// Conditions: `text` (some node's label/value contains it), `id` (node exists),
/// `gone` (no node with that id or text), `state` = {"path": "/count", "equals": 3}.
async fn wait_for(
    window_handle: AnyWindowHandle,
    request: &Value,
    state: &StateFn,
    cx: &mut AsyncApp,
) -> Result<Value> {
    let timeout = Duration::from_millis(request["timeout_ms"].as_u64().unwrap_or(5000));
    let started = Instant::now();
    let mut polls = 0u32;
    loop {
        polls += 1;
        let matched = cx.update(|cx| -> Result<Option<Value>> {
            if let Some(condition) = request.get("state") {
                let pointer = condition["path"].as_str().unwrap_or("");
                // Same shape as the `state` reply's `app` key, so pointers copy over: `/app/route/kind`.
                let actual = json!({"app": state(cx)})
                    .pointer(pointer)
                    .cloned()
                    .unwrap_or(Value::Null);
                return Ok((actual == condition["equals"]).then(|| json!({"state": actual})));
            }
            window_handle.update(cx, |_, window, cx| -> Result<Option<Value>> {
                settle(window, cx);
                let nodes = ax::tree(window, cx)?;
                let find = |needle: &Value, by_id: bool| -> Option<Value> {
                    let needle = needle.as_str()?;
                    nodes
                        .iter()
                        .find(|node| {
                            if by_id {
                                node.id.as_deref() == Some(needle)
                            } else {
                                node.matches_text(needle)
                            }
                        })
                        .map(ax::Node::to_json)
                };
                if let Some(gone) = request.get("gone") {
                    let present = find(gone, true).or_else(|| find(gone, false));
                    return Ok(present.is_none().then(|| json!({"gone": gone})));
                }
                if let Some(id) = request.get("id") {
                    return Ok(find(id, true));
                }
                if let Some(text) = request.get("text") {
                    return Ok(find(text, false));
                }
                bail!("wait_for needs one of: text, id, gone, state")
            })?
        })?;
        if let Some(matched) = matched {
            return Ok(json!({
                "matched": matched,
                "polls": polls,
                "waited_ms": started.elapsed().as_millis() as u64,
            }));
        }
        if started.elapsed() >= timeout {
            bail!(
                "wait_for timed out after {} ms ({polls} polls)",
                timeout.as_millis()
            );
        }
        cx.background_executor()
            .timer(Duration::from_millis(25))
            .await;
    }
}

fn xy(value: &Value) -> Result<Point<Pixels>> {
    let x = value.get(0).and_then(Value::as_f64);
    let y = value.get(1).and_then(Value::as_f64);
    match (x, y) {
        (Some(x), Some(y)) => Ok(point(px(x as f32), px(y as f32))),
        _ => bail!("expected [x, y], got {value}"),
    }
}

fn parse_modifiers(request: &Value, cx: &App) -> Result<Modifiers> {
    match request["modifiers"].as_str() {
        None | Some("") => Ok(Modifiers::default()),
        Some(modifiers) => Ok(Keystroke::parse_with_os(
            &format!("{modifiers}-x"),
            cx.platform_info().os,
        )
        .map_err(|error| anyhow!("bad modifiers {modifiers:?}: {error}"))?
        .modifiers),
    }
}

/// A target is window coordinates (`x`,`y` in logical pixels, origin top-left of the content
/// view; the same space as the screenshot divided by `scale`) or a node chosen by `id`
/// (the element's `accessibility_id`), `label` (substring) or `ref` (tree path).
fn resolve_target(
    request: &Value,
    window: &mut Window,
    cx: &mut App,
) -> Result<(Point<Pixels>, Option<ax::Node>)> {
    if let (Some(x), Some(y)) = (request["x"].as_f64(), request["y"].as_f64()) {
        return Ok((point(px(x as f32), px(y as f32)), None));
    }
    let nodes = ax::tree(window, cx)?;
    let node = if let Some(id) = request["id"].as_str() {
        nodes.iter().find(|node| node.id.as_deref() == Some(id))
    } else if let Some(reference) = request["ref"].as_str() {
        nodes.iter().find(|node| node.reference == reference)
    } else if let Some(label) = request["label"].as_str() {
        nodes.iter().find(|node| node.matches_text(label))
    } else {
        bail!("target needs x+y, id, ref or label")
    };
    let node = node
        .cloned()
        .ok_or_else(|| anyhow!("no element matches {}", request))?;
    let [x, y, width, height] = node.bounds;
    if width <= 0.0 || height <= 0.0 {
        bail!("element {} has empty bounds", node.reference);
    }
    let center = (x + width / 2.0, y + height / 2.0);
    // AX bounds ignore scroll clipping, so a scrolled-out row's center is whatever is drawn there.
    if request["cmd"] != "press"
        && let Some(clip) = clipping_ancestor(&nodes, &node.reference, center)
    {
        bail!(
            "element {} is scrolled out of view (outside {}); scroll it into view first",
            node.reference,
            clip.id.as_deref().unwrap_or(&clip.reference),
        );
    }
    Ok((point(px(center.0 as f32), px(center.1 as f32)), Some(node)))
}

fn clipping_ancestor<'a>(
    nodes: &'a [ax::Node],
    reference: &str,
    (cx, cy): (f64, f64),
) -> Option<&'a ax::Node> {
    nodes.iter().find(|ancestor| {
        let [x, y, width, height] = ancestor.bounds;
        let is_ancestor = reference
            .strip_prefix(ancestor.reference.as_str())
            .is_some_and(|rest| rest.starts_with('.'));
        let inside = (x..=x + width).contains(&cx) && (y..=y + height).contains(&cy);
        is_ancestor && width > 0.0 && height > 0.0 && !inside
    })
}

/// In-process NSAccessibility access to the window's own AccessKit tree.
///
/// Reading your own process's accessibility objects needs no TCC permission; the
/// Accessibility permission only gates *other* processes using the AX client API.
mod ax {
    use anyhow::{Result, anyhow, bail};
    use gpui_kit::{App, Window};
    use objc2::{
        class,
        encode::{Encode, Encoding},
        msg_send,
        runtime::{AnyObject, Sel},
        sel,
    };
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use serde_json::{Value, json};
    use std::ffi::{CStr, c_char};

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    pub struct NSPoint {
        pub x: f64,
        pub y: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    pub struct NSSize {
        pub width: f64,
        pub height: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    pub struct NSRect {
        pub origin: NSPoint,
        pub size: NSSize,
    }
    // SAFETY: layouts and encodings match CoreGraphics' CGPoint / CGSize / CGRect on 64-bit.
    unsafe impl Encode for NSPoint {
        const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
    }
    unsafe impl Encode for NSSize {
        const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
    }
    unsafe impl Encode for NSRect {
        const ENCODING: Encoding =
            Encoding::Struct("CGRect", &[NSPoint::ENCODING, NSSize::ENCODING]);
    }

    #[derive(Clone, Debug)]
    pub struct Node {
        /// Path of child indexes from the window root, e.g. "0.2.1".
        pub reference: String,
        pub depth: usize,
        pub role: String,
        pub id: Option<String>,
        pub label: Option<String>,
        pub value: Option<String>,
        /// x, y, width, height in window logical pixels (origin top-left of the content view).
        pub bounds: [f64; 4],
        pub enabled: bool,
        pub focused: bool,
        pub actions: Vec<String>,
        pub children: usize,
        pointer: *mut AnyObject,
    }

    impl Node {
        pub fn to_json(&self) -> Value {
            let mut value = json!({
                "ref": self.reference,
                "depth": self.depth,
                "role": self.role,
                "bounds": self.bounds.map(|v| (v * 100.0).round() / 100.0),
            });
            if let Some(id) = &self.id {
                value["id"] = json!(id);
            }
            if let Some(label) = &self.label {
                value["label"] = json!(label);
            }
            if let Some(text) = &self.value {
                value["value"] = json!(text);
            }
            if !self.enabled {
                value["disabled"] = json!(true);
            }
            if self.focused {
                value["focused"] = json!(true);
            }
            if !self.actions.is_empty() {
                value["actions"] = json!(self.actions);
            }
            if self.children > 0 {
                value["children"] = json!(self.children);
            }
            value
        }

        pub fn matches_text(&self, needle: &str) -> bool {
            let needle = needle.to_lowercase();
            [&self.label, &self.value]
                .into_iter()
                .flatten()
                .any(|text| text.to_lowercase().contains(&needle))
        }
    }

    fn ns_view(window: &Window) -> Result<*mut AnyObject> {
        let handle = HasWindowHandle::window_handle(window)
            .map_err(|error| anyhow!("window handle: {error}"))?;
        match handle.as_raw() {
            RawWindowHandle::AppKit(handle) => Ok(handle.ns_view.as_ptr().cast()),
            other => bail!("not an AppKit window: {other:?}"),
        }
    }

    unsafe fn responds(object: *mut AnyObject, selector: Sel) -> bool {
        unsafe { msg_send![object, respondsToSelector: selector] }
    }

    unsafe fn string(object: *mut AnyObject) -> Option<String> {
        unsafe {
            if object.is_null() {
                return None;
            }
            let is_string: bool = msg_send![object, isKindOfClass: class!(NSString)];
            let text: *mut AnyObject = if is_string {
                object
            } else {
                msg_send![object, description]
            };
            if text.is_null() {
                return None;
            }
            let utf8: *const c_char = msg_send![text, UTF8String];
            if utf8.is_null() {
                return None;
            }
            Some(CStr::from_ptr(utf8).to_string_lossy().into_owned())
        }
    }

    unsafe fn array(object: *mut AnyObject) -> Vec<*mut AnyObject> {
        unsafe {
            if object.is_null() {
                return Vec::new();
            }
            let count: usize = msg_send![object, count];
            (0..count)
                .map(|index| msg_send![object, objectAtIndex: index])
                .collect()
        }
    }

    /// The content view's rectangle in screen coordinates (points, origin bottom-left).
    unsafe fn view_on_screen(view: *mut AnyObject) -> NSRect {
        unsafe {
            let ns_window: *mut AnyObject = msg_send![view, window];
            let bounds: NSRect = msg_send![view, bounds];
            let in_window: NSRect =
                msg_send![view, convertRect: bounds, toView: std::ptr::null::<AnyObject>()];
            if ns_window.is_null() {
                return in_window;
            }
            msg_send![ns_window, convertRectToScreen: in_window]
        }
    }

    /// Facts about the NSWindow backing this GPUI window.
    pub fn os_window(window: &Window) -> Result<Value> {
        let view = ns_view(window)?;
        unsafe {
            let ns_window: *mut AnyObject = msg_send![view, window];
            if ns_window.is_null() {
                bail!("view has no NSWindow");
            }
            let number: isize = msg_send![ns_window, windowNumber];
            let frame: NSRect = msg_send![ns_window, frame];
            let content = view_on_screen(view);
            let visible: bool = msg_send![ns_window, isVisible];
            let key: bool = msg_send![ns_window, isKeyWindow];
            let main: bool = msg_send![ns_window, isMainWindow];
            let on_active_space: bool = msg_send![ns_window, isOnActiveSpace];
            let occlusion: usize = msg_send![ns_window, occlusionState];
            let screen: *mut AnyObject = msg_send![ns_window, screen];
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let app_active: bool = msg_send![app, isActive];
            Ok(json!({
                "window_number": number,
                "frame": [frame.origin.x, frame.origin.y, frame.size.width, frame.size.height],
                "content_on_screen": [
                    content.origin.x, content.origin.y, content.size.width, content.size.height
                ],
                "titlebar_height": frame.size.height - content.size.height,
                "is_visible": visible,
                "is_key": key,
                "is_main": main,
                "on_active_space": on_active_space,
                // NSWindowOcclusionStateVisible = 1 << 1
                "occlusion_visible": occlusion & 2 != 0,
                "has_screen": !screen.is_null(),
                "app_active": app_active,
            }))
        }
    }

    /// Lab-only window presentation changes on this process's own NSWindow.
    pub fn os_window_command(window: &Window, request: &Value) -> Result<()> {
        let view = ns_view(window)?;
        unsafe {
            let ns_window: *mut AnyObject = msg_send![view, window];
            if ns_window.is_null() {
                bail!("view has no NSWindow");
            }
            let nil: *mut AnyObject = std::ptr::null_mut();
            match request["order"].as_str() {
                Some("out") => {
                    let _: () = msg_send![ns_window, orderOut: nil];
                }
                Some("back") => {
                    let _: () = msg_send![ns_window, orderBack: nil];
                }
                Some("front") => {
                    // Shows the window above others without activating the app or taking key.
                    let _: () = msg_send![ns_window, orderFrontRegardless];
                }
                Some("miniaturize") => {
                    let _: () = msg_send![ns_window, miniaturize: nil];
                }
                Some("deminiaturize") => {
                    let _: () = msg_send![ns_window, deminiaturize: nil];
                }
                Some(other) => bail!("unknown order {other:?}"),
                None => {}
            }
            if let (Some(x), Some(y)) = (request["x"].as_f64(), request["y"].as_f64()) {
                // Screen points, origin bottom-left of the primary display.
                let _: () = msg_send![ns_window, setFrameOrigin: NSPoint { x, y }];
            }
        }
        Ok(())
    }

    /// AccessKit's SubclassingAdapter is installed on `NSWindow.contentView`, which is NOT the
    /// view in GPUI's raw window handle (GPUI's view is a subview of the content view).
    fn content_view(window: &Window) -> Result<*mut AnyObject> {
        let view = ns_view(window)?;
        unsafe {
            let ns_window: *mut AnyObject = msg_send![view, window];
            if ns_window.is_null() {
                bail!("view has no NSWindow");
            }
            let content: *mut AnyObject = msg_send![ns_window, contentView];
            if content.is_null() {
                bail!("window has no contentView");
            }
            Ok(content)
        }
    }

    /// Ask AccessKit for the tree once so it activates, then draw so GPUI builds one.
    pub fn activate(window: &mut Window, cx: &mut App) -> Result<()> {
        let view = content_view(window)?;
        if !window.is_a11y_active() {
            unsafe {
                // AccessKit's SubclassingAdapter overrides this selector on the view; the first
                // call runs GPUI's activation handler, which flips its `active_flag`.
                let _: *mut AnyObject = msg_send![view, accessibilityChildren];
            }
            window.refresh();
        }
        let arena = window.draw(cx);
        arena.clear(cx);
        if !window.is_a11y_active() {
            bail!("accessibility did not activate (was the app built with new_inaccessible?)");
        }
        Ok(())
    }

    pub fn tree(window: &mut Window, cx: &mut App) -> Result<Vec<Node>> {
        activate(window, cx)?;
        let view = content_view(window)?;
        let mut nodes = Vec::new();
        objc2::rc::autoreleasepool(|_| unsafe {
            let origin = view_on_screen(view);
            let roots: *mut AnyObject = msg_send![view, accessibilityChildren];
            for (index, root) in array(roots).into_iter().enumerate() {
                walk(root, index.to_string(), 0, &origin, &mut nodes);
            }
        });
        Ok(nodes)
    }

    unsafe fn walk(
        element: *mut AnyObject,
        reference: String,
        depth: usize,
        origin: &NSRect,
        nodes: &mut Vec<Node>,
    ) {
        unsafe {
            if element.is_null() || nodes.len() >= 5000 || depth > 64 {
                return;
            }
            let text = |selector: Sel| -> Option<String> {
                if !responds(element, selector) {
                    return None;
                }
                let object: *mut AnyObject = msg_send![element, performSelector: selector];
                string(object).filter(|text| !text.is_empty())
            };
            let flag = |selector: Sel, default: bool| -> bool {
                if !responds(element, selector) {
                    return default;
                }
                match selector {
                    s if s == sel!(isAccessibilityEnabled) => {
                        msg_send![element, isAccessibilityEnabled]
                    }
                    s if s == sel!(isAccessibilityFocused) => {
                        msg_send![element, isAccessibilityFocused]
                    }
                    _ => default,
                }
            };
            let frame: NSRect = if responds(element, sel!(accessibilityFrame)) {
                msg_send![element, accessibilityFrame]
            } else {
                NSRect::default()
            };
            let children: Vec<*mut AnyObject> = if responds(element, sel!(accessibilityChildren)) {
                let list: *mut AnyObject = msg_send![element, accessibilityChildren];
                array(list)
            } else {
                Vec::new()
            };
            let actions = if responds(element, sel!(accessibilityActionNames)) {
                let list: *mut AnyObject = msg_send![element, accessibilityActionNames];
                array(list)
                    .into_iter()
                    .filter_map(|name| string(name))
                    .collect()
            } else {
                Vec::new()
            };
            nodes.push(Node {
                reference: reference.clone(),
                depth,
                role: text(sel!(accessibilityRole)).unwrap_or_else(|| "?".into()),
                id: text(sel!(accessibilityIdentifier)),
                label: text(sel!(accessibilityTitle)),
                value: text(sel!(accessibilityValue)),
                bounds: [
                    frame.origin.x - origin.origin.x,
                    (origin.origin.y + origin.size.height) - (frame.origin.y + frame.size.height),
                    frame.size.width,
                    frame.size.height,
                ],
                enabled: flag(sel!(isAccessibilityEnabled), true),
                focused: flag(sel!(isAccessibilityFocused), false),
                actions,
                children: children.len(),
                pointer: element,
            });
            for (index, child) in children.into_iter().enumerate() {
                walk(
                    child,
                    format!("{reference}.{index}"),
                    depth + 1,
                    origin,
                    nodes,
                );
            }
        }
    }

    /// Runs the element's press action (GPUI routes it to its `on_click` listeners).
    pub fn perform_press(node: &Node) -> bool {
        unsafe {
            if !responds(node.pointer, sel!(accessibilityPerformPress)) {
                return false;
            }
            msg_send![node.pointer, accessibilityPerformPress]
        }
    }
}
