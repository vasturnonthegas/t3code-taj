//! `t3-drive`: drive one running Tern instance (built with `--features drive`) from a shell.
//!
//! ```text
//! t3-drive [--dir DIR] [--via auto|tcp|spool] [--timeout SECS] <command> [options]
//!
//!   ping | windows | state | tree [--text] | tree-debug | quit
//!   menu [PATH]                         list the menu bar, or click "File/New Thread"
//!   screenshot [--out PATH] [--no-settle]
//!   click  (--id ID | --label TEXT | --ref REF | --x X --y Y) [--button left|right|middle]
//!          [--count N] [--modifiers cmd-shift]
//!   hover  (target)            scroll (target) [--dx PX] [--dy PX]
//!   press  (--id | --label | --ref)      accessibility press, no pointer
//!   drag   --from X,Y --to X,Y [--steps N]
//!   key    "cmd-a" | "up up enter"       keystrokes through the keymap
//!   type   "literal text"
//!   wait-for (--text T | --id ID | --gone T | --state /json/pointer=VALUE) [--timeout-ms MS]
//!   raw '{"cmd": ...}'                  e.g. '{"cmd":"resize","width":900,"height":600}'
//! ```
//!
//! `--window ID` (from `windows`) targets another window, e.g. a pop-out.
//! DIR defaults to `$T3_DRIVE_DIR`. Prints the driver's JSON reply. Exit 0 ok, 1 driver error,
//! 2 unreachable. Unix sockets are not offered: the agent sandbox cannot connect to them.

use serde_json::{Map, Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const USAGE: &str = "usage: t3-drive [--dir DIR] [--via auto|tcp|spool] [--timeout SECS] <command> [options]\n\
commands: ping windows menu state tree tree-debug quit screenshot click hover scroll press drag key type wait-for raw";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(args) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("t3-drive: {message}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

struct Args {
    rest: Vec<String>,
}

impl Args {
    fn flag(&mut self, name: &str) -> bool {
        if let Some(index) = self.rest.iter().position(|arg| arg == name) {
            self.rest.remove(index);
            true
        } else {
            false
        }
    }

    fn value(&mut self, name: &str) -> Result<Option<String>, String> {
        let Some(index) = self.rest.iter().position(|arg| arg == name) else {
            return Ok(None);
        };
        if index + 1 >= self.rest.len() {
            return Err(format!("{name} needs a value"));
        }
        let value = self.rest.remove(index + 1);
        self.rest.remove(index);
        Ok(Some(value))
    }

    fn number(&mut self, name: &str) -> Result<Option<f64>, String> {
        self.value(name)?
            .map(|value| {
                value
                    .parse::<f64>()
                    .map_err(|_| format!("{name}: not a number: {value}"))
            })
            .transpose()
    }

    fn positional(&mut self, what: &str) -> Result<String, String> {
        if self.rest.is_empty() {
            return Err(format!("missing {what}"));
        }
        Ok(self.rest.remove(0))
    }
}

fn pair(text: &str) -> Result<Value, String> {
    let (x, y) = text
        .split_once(',')
        .ok_or_else(|| format!("expected X,Y, got {text}"))?;
    let x: f64 = x.trim().parse().map_err(|_| format!("bad X in {text}"))?;
    let y: f64 = y.trim().parse().map_err(|_| format!("bad Y in {text}"))?;
    Ok(json!([x, y]))
}

fn add_target(args: &mut Args, request: &mut Map<String, Value>) -> Result<(), String> {
    for key in ["id", "label", "ref", "modifiers"] {
        if let Some(value) = args.value(&format!("--{key}"))? {
            request.insert(key.into(), json!(value));
        }
    }
    for key in ["x", "y"] {
        if let Some(value) = args.number(&format!("--{key}"))? {
            request.insert(key.into(), json!(value));
        }
    }
    Ok(())
}

fn run(raw: Vec<String>) -> Result<ExitCode, String> {
    let mut args = Args { rest: raw };
    let dir = args
        .value("--dir")?
        .or_else(|| {
            std::env::var("T3_DRIVE_DIR")
                .ok()
                .filter(|dir| !dir.is_empty())
        })
        .ok_or("set --dir or T3_DRIVE_DIR")?;
    let via = args
        .value("--via")?
        .or_else(|| std::env::var("T3_DRIVE_VIA").ok())
        .unwrap_or_else(|| "auto".into());
    let timeout = Duration::from_secs_f64(args.number("--timeout")?.unwrap_or(30.0));
    let window = args.number("--window")?;
    let command = args.positional("command")?;
    let mut text_tree = false;

    let mut request = Map::new();
    match command.as_str() {
        "raw" => {
            let body = args.positional("json")?;
            request = serde_json::from_str::<Map<String, Value>>(&body)
                .map_err(|error| format!("raw: {error}"))?;
        }
        "screenshot" => {
            request.insert("cmd".into(), json!("screenshot"));
            if let Some(out) = args.value("--out")? {
                let path = std::path::absolute(&out).map_err(|error| error.to_string())?;
                request.insert("path".into(), json!(path));
            }
            if args.flag("--no-settle") {
                request.insert("settle".into(), json!(false));
            }
        }
        "click" | "hover" | "scroll" | "press" => {
            request.insert("cmd".into(), json!(command));
            add_target(&mut args, &mut request)?;
            if command == "click" {
                let button = args.value("--button")?.unwrap_or_else(|| "left".into());
                let count = args.number("--count")?.unwrap_or(1.0);
                request.insert("button".into(), json!(button));
                request.insert("count".into(), json!(count as u64));
            }
            if command == "scroll" {
                request.insert("dx".into(), json!(args.number("--dx")?.unwrap_or(0.0)));
                request.insert("dy".into(), json!(args.number("--dy")?.unwrap_or(0.0)));
            }
        }
        "drag" => {
            let from = args.value("--from")?.ok_or("drag needs --from X,Y")?;
            let to = args.value("--to")?.ok_or("drag needs --to X,Y")?;
            request.insert("cmd".into(), json!("drag"));
            request.insert("from".into(), pair(&from)?);
            request.insert("to".into(), pair(&to)?);
            request.insert(
                "steps".into(),
                json!(args.number("--steps")?.unwrap_or(8.0) as u64),
            );
        }
        "key" => {
            request.insert("cmd".into(), json!("key"));
            request.insert("keys".into(), json!(args.positional("keys")?));
        }
        "type" => {
            request.insert("cmd".into(), json!("type"));
            request.insert("text".into(), json!(args.positional("text")?));
        }
        "wait-for" => {
            request.insert("cmd".into(), json!("wait_for"));
            let timeout_ms = args.number("--timeout-ms")?.unwrap_or(5000.0);
            request.insert("timeout_ms".into(), json!(timeout_ms as u64));
            for key in ["text", "id", "gone"] {
                if let Some(value) = args.value(&format!("--{key}"))? {
                    request.insert(key.into(), json!(value));
                }
            }
            if let Some(state) = args.value("--state")? {
                let (pointer, value) = state.split_once('=').unwrap_or((state.as_str(), ""));
                let value = serde_json::from_str::<Value>(value).unwrap_or_else(|_| json!(value));
                request.insert("state".into(), json!({"path": pointer, "equals": value}));
            }
        }
        "tree" => {
            text_tree = args.flag("--text");
            request.insert("cmd".into(), json!("tree"));
        }
        "menu" => {
            request.insert("cmd".into(), json!("menu"));
            if let Some(path) = args
                .rest
                .first()
                .filter(|arg| !arg.starts_with("--"))
                .cloned()
            {
                args.rest.remove(0);
                request.insert("path".into(), json!(path));
            }
        }
        "ping" | "windows" | "state" | "tree-debug" | "quit" => {
            request.insert("cmd".into(), json!(command.replace('-', "_")));
        }
        other => return Err(format!("unknown command {other}")),
    }
    if let Some(window) = window.or(args.number("--window")?) {
        request.insert("window".into(), json!(window as u64));
    }
    if !args.rest.is_empty() {
        return Err(format!("unexpected arguments: {}", args.rest.join(" ")));
    }

    let reply = match call(Path::new(&dir), &via, &Value::Object(request), timeout) {
        Ok(reply) => reply,
        Err(error) => {
            println!(
                "{}",
                json!({"ok": false, "unreachable": true, "error": error})
            );
            return Ok(ExitCode::from(2));
        }
    };
    let ok = reply.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if text_tree && ok {
        print_tree(&reply);
    } else {
        println!("{reply}");
    }
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn print_tree(reply: &Value) {
    let nodes = reply
        .pointer("/result/nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for node in nodes {
        let depth = node.get("depth").and_then(Value::as_u64).unwrap_or(0) as usize;
        let bounds: Vec<f64> = node
            .get("bounds")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default();
        let mut line = format!(
            "{}{} {}",
            "  ".repeat(depth),
            node.get("ref").and_then(Value::as_str).unwrap_or("?"),
            node.get("role").and_then(Value::as_str).unwrap_or("?"),
        );
        for key in ["id", "label", "value"] {
            if let Some(value) = node.get(key).and_then(Value::as_str) {
                line.push_str(&format!(" {key}={value:?}"));
            }
        }
        for flag in ["focused", "disabled"] {
            if node.get(flag).and_then(Value::as_bool) == Some(true) {
                line.push_str(&format!(" [{flag}]"));
            }
        }
        if let [x, y, w, h] = bounds[..] {
            line.push_str(&format!(" @{x:.0},{y:.0} {w:.0}x{h:.0}"));
        }
        println!("{line}");
    }
}

fn call(dir: &Path, via: &str, request: &Value, timeout: Duration) -> Result<Value, String> {
    let endpoint_path = dir.join("endpoint.json");
    let endpoint: Value = std::fs::read_to_string(&endpoint_path)
        .map_err(|error| format!("no endpoint.json in {}: {error}", dir.display()))
        .and_then(|text| serde_json::from_str(&text).map_err(|error| error.to_string()))?;
    let order: &[&str] = match via {
        "auto" => &["tcp", "spool"],
        "tcp" => &["tcp"],
        "spool" => &["spool"],
        other => return Err(format!("unknown transport {other}")),
    };
    let mut errors = Vec::new();
    for name in order {
        let result = match *name {
            "tcp" => via_tcp(&endpoint, request, timeout),
            _ => via_spool(dir, &endpoint, request, timeout),
        };
        match result {
            Ok(mut reply) => {
                if let Some(object) = reply.as_object_mut() {
                    object.insert("via".into(), json!(name));
                }
                return Ok(reply);
            }
            Err(error) => errors.push(format!("{name}: {error}")),
        }
    }
    Err(errors.join("; "))
}

fn via_tcp(endpoint: &Value, request: &Value, timeout: Duration) -> Result<Value, String> {
    let port = endpoint
        .get("tcp_port")
        .and_then(Value::as_u64)
        .ok_or("instance has no tcp_port (start it with T3_DRIVE_PORT=0)")?;
    let address = format!("127.0.0.1:{port}")
        .parse()
        .map_err(|error: std::net::AddrParseError| error.to_string())?;
    let mut stream =
        TcpStream::connect_timeout(&address, timeout).map_err(|error| error.to_string())?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|error| error.to_string())?;
    stream
        .write_all(format!("{request}\n").as_bytes())
        .map_err(|error| error.to_string())?;
    let mut line = String::new();
    BufReader::new(stream)
        .read_line(&mut line)
        .map_err(|error| error.to_string())?;
    serde_json::from_str(&line).map_err(|error| format!("bad reply: {error}"))
}

fn via_spool(
    dir: &Path,
    endpoint: &Value,
    request: &Value,
    timeout: Duration,
) -> Result<Value, String> {
    let spool = endpoint
        .get("spool")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join("spool"));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let name = format!("{nanos}-{}", std::process::id());
    let tmp = spool.join(format!("{name}.tmp"));
    std::fs::write(&tmp, request.to_string()).map_err(|error| error.to_string())?;
    std::fs::rename(&tmp, spool.join(format!("{name}.req.json")))
        .map_err(|error| error.to_string())?;
    let reply_path = spool.join(format!("{name}.res.json"));
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(&reply_path)
            && let Ok(reply) = serde_json::from_str::<Value>(&text)
        {
            std::fs::remove_file(&reply_path).ok();
            return Ok(reply);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err(format!(
        "no reply in {} after {timeout:?} (is the app running?)",
        spool.display()
    ))
}
