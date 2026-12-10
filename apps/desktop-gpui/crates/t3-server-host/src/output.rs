//! Per-run stdout/stderr capture (`DesktopBackendManager.ts:809-814,1144-1169`).

use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex, mpsc::Sender};

use crate::{HostEvent, Shared, spawn_named};

const TAIL_CHARS: usize = 4_000;
const START: &str = "Running database migrations";
const STEP: &str = "Upgrading database";
const FINISH: &str = "Migrations ran successfully";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DatabaseMigrationProgress {
    pub current: u64,
    pub total: u64,
}

/// Mirrors `packages/shared/src/databaseMigrationLog.ts:9-42`.
pub(super) fn is_running_database_migrations(output: &str) -> bool {
    output.rfind(START).max(output.rfind(STEP)) > output.rfind(FINISH)
}

fn migration_progress(
    output: &str,
    previous: Option<DatabaseMigrationProgress>,
) -> Option<DatabaseMigrationProgress> {
    let step = output.rfind(STEP);
    let start = output.rfind(START);
    let finish = output.rfind(FINISH);
    if start.max(step) <= finish {
        return if finish.is_some() { None } else { previous };
    }
    if step < start {
        return None;
    }
    let line = output[step?..].lines().next()?;
    fn pair(s: &str, end: char) -> Option<(&str, &str)> {
        let (a, b) = s.split_once(end)?.0.split_once(" of ")?;
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        (digits(a) && digits(b)).then_some((a, b))
    }
    let fields = line
        .strip_prefix("Upgrading database (")
        .and_then(|s| pair(s, ')'))
        .or_else(|| {
            line.match_indices("progress").find_map(|(i, _)| {
                let rest = &line[i + "progress".len()..];
                let value = rest.strip_prefix('=').or_else(|| {
                    line[..i].ends_with('"').then_some(())?;
                    Some(
                        rest.strip_prefix('"')?
                            .trim_start()
                            .strip_prefix(':')?
                            .trim_start(),
                    )
                })?;
                pair(value.strip_prefix('"')?, '"')
            })
        })
        .and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?)));
    match fields {
        Some((current, total)) if current > 0 && current <= total && total < (1 << 53) => {
            Some(DatabaseMigrationProgress { current, total })
        }
        _ => previous,
    }
}

struct Capture {
    text: String,
    starting: bool,
}

pub(super) struct RunOutput {
    capture: Mutex<Capture>,
    shared: Arc<Shared>,
}

impl RunOutput {
    pub fn new(shared: Arc<Shared>) -> Self {
        Self {
            capture: Mutex::new(Capture {
                text: String::new(),
                starting: true,
            }),
            shared,
        }
    }

    pub fn tail(&self) -> String {
        self.capture.lock().unwrap().text.clone()
    }

    pub fn migrating(&self) -> bool {
        let capture = self.capture.lock().unwrap();
        self.shared
            .state
            .lock()
            .unwrap()
            .migration_progress
            .is_some()
            || is_running_database_migrations(&capture.text)
    }

    // Called under the capture lock, so stdout, stderr and the final clear publish in order.
    fn update_progress(
        &self,
        f: impl FnOnce(Option<DatabaseMigrationProgress>) -> Option<DatabaseMigrationProgress>,
    ) {
        let mut state = self.shared.state.lock().unwrap();
        let next = f(state.migration_progress);
        if next != state.migration_progress {
            state.migration_progress = next;
            drop(state);
            self.shared.emit(HostEvent::DatabaseMigrationProgress(next));
        }
    }

    pub fn finish_startup(&self) {
        let mut capture = self.capture.lock().unwrap();
        capture.starting = false;
        self.update_progress(|_| None);
    }

    fn append(&self, bytes: &[u8]) {
        let mut capture = self.capture.lock().unwrap();
        capture.text.push_str(&String::from_utf8_lossy(bytes));
        if capture.starting {
            self.update_progress(|previous| migration_progress(&capture.text, previous));
        }
        trim_tail(&mut capture.text);
    }

    pub fn drain(
        self: &Arc<Self>,
        mut stream: impl Read + Send + 'static,
        mut log: Option<File>,
        draining: Sender<()>,
    ) {
        let output = Arc::clone(self);
        spawn_named("t3-server-output", move || {
            let _draining = draining;
            let mut buf = [0u8; 8192];
            let mut pending = 0;
            loop {
                let n = match stream.read(&mut buf[pending..]) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                let end = pending + n;
                if let Some(log) = &mut log {
                    let _ = log.write_all(&buf[pending..end]);
                }
                // Keep an incomplete UTF-8 suffix on its own stream, not in the combined tail.
                pending = (1..=end.min(3))
                    .find(|k| {
                        std::str::from_utf8(&buf[end - k..end])
                            .is_err_and(|e| e.valid_up_to() == 0 && e.error_len().is_none())
                    })
                    .unwrap_or(0);
                output.append(&buf[..end - pending]);
                buf.copy_within(end - pending..end, 0);
            }
            if pending != 0 {
                output.append(&buf[..pending]);
            }
        });
    }
}

// JS slice(-4000).toWellFormed() counts UTF-16 units, not UTF-8 bytes or Unicode scalars.
fn trim_tail(text: &mut String) {
    if text.len() <= TAIL_CHARS {
        return;
    }
    if text.is_ascii() {
        text.drain(..text.len() - TAIL_CHARS);
        return;
    }
    let mut remaining = TAIL_CHARS;
    for (i, c) in text.char_indices().rev() {
        if c.len_utf16() > remaining {
            text.drain(..i + c.len_utf8());
            if remaining == 1 {
                text.insert(0, char::REPLACEMENT_CHARACTER);
            }
            break;
        }
        remaining -= c.len_utf16();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_or_invalid_steps_keep_last_known_progress() {
        let last = Some(DatabaseMigrationProgress {
            current: 1,
            total: 3,
        });
        for output in [
            "unrelated output after the step fell out of the tail",
            "Upgrading database (2 of ",
            "Upgrading database (0 of 3)",
            "Upgrading database (4 of 3)",
            "Upgrading database (1 of 9007199254740992)",
        ] {
            assert_eq!(migration_progress(output, last), last, "{output}");
        }
        assert_eq!(migration_progress(START, last), None);
    }

    #[test]
    fn diagnostic_tail_replaces_a_split_surrogate_at_the_cut() {
        let suffix = "x".repeat(3999);
        let mut text = format!("discard\u{1f4a1}{suffix}");
        trim_tail(&mut text);
        assert_eq!(text, format!("\u{fffd}{suffix}"));
    }
}
