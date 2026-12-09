//! Size-rotated child output log plus an in-memory tail for failure reports.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;
/// The live file plus `.1` ..= `.9`.
pub const LOG_FILES: u32 = 10;
const TAIL_LINES: usize = 40;

pub struct RotatingLog {
    path: PathBuf,
    max_bytes: u64,
    files: u32,
    file: File,
    size: u64,
}

impl RotatingLog {
    pub fn open(path: &Path, max_bytes: u64, files: u32) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let size = file.metadata()?.len();
        Ok(Self {
            path: path.to_owned(),
            max_bytes,
            files: files.max(2),
            file,
            size,
        })
    }

    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        let len = line.len() as u64 + 1;
        if self.size > 0 && self.size + len > self.max_bytes {
            self.rotate()?;
        }
        writeln!(self.file, "{line}")?;
        self.size += len;
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        let _ = fs::remove_file(self.numbered(self.files - 1));
        for index in (1..self.files - 1).rev() {
            let from = self.numbered(index);
            if from.exists() {
                fs::rename(&from, self.numbered(index + 1))?;
            }
        }
        fs::rename(&self.path, self.numbered(1))?;
        self.file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        self.size = 0;
        Ok(())
    }

    fn numbered(&self, index: u32) -> PathBuf {
        let mut name = OsString::from(self.path.as_os_str());
        name.push(format!(".{index}"));
        name.into()
    }
}

/// Child output: every line goes to the rotating file (best effort) and a short tail.
pub struct ChildLog {
    file: Option<RotatingLog>,
    tail: VecDeque<String>,
}

impl ChildLog {
    pub fn open(path: &Path) -> Self {
        let file = RotatingLog::open(path, LOG_MAX_BYTES, LOG_FILES)
            .inspect_err(|err| tracing::warn!(?path, %err, "server child log unavailable"))
            .ok();
        Self {
            file,
            tail: VecDeque::with_capacity(TAIL_LINES),
        }
    }

    pub fn line(&mut self, line: &str) {
        if let Some(file) = &mut self.file
            && let Err(err) = file.write_line(line)
        {
            tracing::warn!(%err, "writing server child log failed; continuing without it");
            self.file = None;
        }
        if self.tail.len() == TAIL_LINES {
            self.tail.pop_front();
        }
        self.tail.push_back(line.to_owned());
    }

    pub fn tail(&self) -> String {
        self.tail
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: PathBuf) -> String {
        fs::read_to_string(path).unwrap_or_default()
    }

    #[test]
    fn rotates_by_size_and_keeps_a_bounded_number_of_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs/server-child.log");
        let mut log = RotatingLog::open(&path, 20, 3).unwrap();
        for i in 0..8 {
            log.write_line(&format!("line-{i}-xxxxxx")).unwrap();
        }
        // 15 bytes per line, 20-byte cap: one line per file, newest in the live file.
        assert_eq!(read(path.clone()), "line-7-xxxxxx\n");
        assert_eq!(read(log.numbered(1)), "line-6-xxxxxx\n");
        assert_eq!(read(log.numbered(2)), "line-5-xxxxxx\n");
        assert!(!log.numbered(3).exists());
    }

    #[test]
    fn appends_to_an_existing_log_and_counts_its_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server-child.log");
        fs::write(&path, "0123456789\n").unwrap();
        let mut log = RotatingLog::open(&path, 20, 2).unwrap();
        log.write_line("abcdefghij").unwrap();
        assert_eq!(read(path.clone()), "abcdefghij\n");
        assert_eq!(read(log.numbered(1)), "0123456789\n");
    }

    #[test]
    fn tail_keeps_the_last_lines() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = ChildLog::open(&dir.path().join("server-child.log"));
        for i in 0..100 {
            log.line(&format!("{i}"));
        }
        let tail = log.tail();
        assert!(tail.starts_with("60\n"));
        assert!(tail.ends_with("\n99"));
    }
}
