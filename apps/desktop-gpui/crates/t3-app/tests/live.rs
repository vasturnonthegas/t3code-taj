//! Smoke test against the real server. Opt in with `T3_APP_IT=1`; needs `vp i`, a display, and
//! `T3_APP_IT_SEED_DB` pointing at a `statev2.sqlite` to copy (for example the bench golden's
//! `t3/userdata/statev2.sqlite`, see `bench/README.md`).
//!
//! The app runs against a fresh home under `$TMPDIR` that receives a COPY of the seed database;
//! nothing here touches `~/.t3`. Only the pid this test spawned is ever signalled.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn temp_home() -> PathBuf {
    let tmp = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let home = tmp.join(format!("t3-app-it.{}.{stamp}", std::process::id()));
    std::fs::create_dir_all(home.join("home")).unwrap();
    home
}

#[test]
fn launches_reaches_ready_opens_a_thread_and_exits_cleanly() {
    if std::env::var("T3_APP_IT").as_deref() != Ok("1") {
        eprintln!("skipped: set T3_APP_IT=1 (and T3_APP_IT_SEED_DB) to run against a real server");
        return;
    }
    let seed = std::env::var_os("T3_APP_IT_SEED_DB")
        .map(PathBuf::from)
        .expect("T3_APP_IT_SEED_DB must name a statev2.sqlite to copy");
    assert!(seed.is_file(), "{} is not a file", seed.display());
    assert!(
        !seed.starts_with(Path::new(&std::env::var("HOME").unwrap()).join(".t3/userdata")),
        "refusing to seed from the live ~/.t3/userdata"
    );

    let root = temp_home();
    let base = root.join("t3");
    std::fs::create_dir_all(base.join("userdata")).unwrap();
    std::fs::copy(&seed, base.join("userdata/statev2.sqlite")).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_t3-gpui"))
        .args(["--open-thread", "first", "--quit-after-open-ms", "1500"])
        .arg("--base-dir")
        .arg(&base)
        .env("HOME", root.join("home"))
        .env_remove("VITE_HTTP_URL")
        .env_remove("VITE_WS_URL")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn t3-gpui");
    eprintln!("home {} app pid {}", root.display(), child.id());

    let (lines, receive) = mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if lines.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + Duration::from_secs(180);
    let (mut ready, mut opened) = (false, false);
    while !(ready && opened) {
        let left = deadline.saturating_duration_since(Instant::now());
        match receive.recv_timeout(left) {
            Ok(line) if line.starts_with("T3_GPUI_READY") => ready = true,
            Ok(line) if line.starts_with("T3_GPUI_THREAD_OPEN") => {
                assert!(ready, "thread opened before the ready signal");
                assert!(!line.contains("\"rows\":0"), "{line}");
                opened = true;
            }
            Ok(_) => {}
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "no ready/open signal (ready={ready}, opened={opened}); home kept at {}",
                    root.display()
                );
            }
        }
    }

    // The app quits itself after the delay; give it time, then fall back to killing our pid.
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("app did not exit by itself");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(status.success(), "exit status {status}");
    let _ = std::fs::remove_dir_all(&root);
}
