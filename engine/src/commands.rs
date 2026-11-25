//! Non-blocking background reader for live inbound NDJSON [`EngineCommand`]
//! streams.
//!
//! Supports both Unix FIFOs (named pipes) and append-only regular command files
//! (with automatic truncation recovery) using only the Rust standard library.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use crate::data::EngineCommand;

/// Non-blocking receiver for inbound [`EngineCommand`] messages.
#[derive(Debug)]
pub struct CommandReceiver {
    /// Channel fed by the background reader thread.
    rx: Receiver<EngineCommand>,
    /// Shared shutdown signal checked by the background thread.
    stop: Arc<AtomicBool>,
}

impl CommandReceiver {
    /// Drains all currently queued commands without blocking.
    pub fn try_drain(&self) -> Vec<EngineCommand> {
        let mut out = Vec::new();
        while let Ok(cmd) = self.rx.try_recv() {
            out.push(cmd);
        }
        out
    }
}

impl Drop for CommandReceiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Spawns a background thread reading NDJSON [`EngineCommand`] lines from
/// `path`.
///
/// If `path` does not exist yet, parent directories and an empty regular file
/// are created so external wrappers can begin appending immediately.
pub fn spawn_command_reader(
    path: PathBuf,
    poll_interval: Duration,
) -> io::Result<CommandReceiver> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    if !path.exists() {
        OpenOptions::new().create(true).append(true).open(&path)?;
    }

    let is_fifo = is_fifo_path(&path)?;
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let interval = poll_interval.max(Duration::from_millis(5));

    thread::Builder::new()
        .name("graph-cmd-reader".to_string())
        .spawn(move || {
            if is_fifo {
                read_fifo_loop(&path, &tx, &stop_flag, interval);
            } else {
                read_file_loop(&path, &tx, &stop_flag, interval);
            }
        })?;

    Ok(CommandReceiver { rx, stop })
}

/// Returns `true` when `path` refers to a Unix named pipe (FIFO).
fn is_fifo_path(path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        Ok(fs::metadata(path)?.file_type().is_fifo())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(false)
    }
}

/// Parses and forwards a single NDJSON command line, ignoring blank or invalid
/// lines so malformed input never crashes the reader thread.
fn forward_line(line: &str, tx: &Sender<EngineCommand>) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }
    if let Ok(cmd) = serde_json::from_str::<EngineCommand>(trimmed) {
        return tx.send(cmd).is_ok();
    }
    true
}

/// Repeatedly opens and reads lines from a Unix FIFO until `stop` is set or
/// the receiver disconnects.
fn read_fifo_loop(
    path: &Path,
    tx: &Sender<EngineCommand>,
    stop: &AtomicBool,
    interval: Duration,
) {
    while !stop.load(Ordering::Relaxed) {
        let Ok(file) = File::open(path) else {
            thread::sleep(interval);
            continue;
        };
        let mut reader = BufReader::new(file);
        let mut line = String::new();
        loop {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if !forward_line(&line, tx) {
                        return;
                    }
                }
                Err(_) => {
                    thread::sleep(interval);
                    break;
                }
            }
        }
    }
}

/// Incrementally tails complete newline-terminated NDJSON lines from a regular
/// file, resetting cleanly if the file is truncated.
fn read_file_loop(
    path: &Path,
    tx: &Sender<EngineCommand>,
    stop: &AtomicBool,
    interval: Duration,
) {
    let mut offset = 0_u64;
    let mut pending = String::new();

    while !stop.load(Ordering::Relaxed) {
        if let Ok(meta) = fs::metadata(path) {
            let len = meta.len();
            if len < offset {
                offset = 0;
                pending.clear();
            }
            if len > offset
                && let Ok(mut file) = File::open(path)
                && file.seek(SeekFrom::Start(offset)).is_ok()
            {
                let mut chunk = String::new();
                if let Ok(read_bytes) = file.read_to_string(&mut chunk)
                    && read_bytes > 0
                {
                    offset += read_bytes as u64;
                    pending.push_str(&chunk);
                    while let Some(pos) = pending.find('\n') {
                        let line: String = pending.drain(..=pos).collect();
                        if !forward_line(&line, tx) {
                            return;
                        }
                    }
                }
            }
        }
        thread::sleep(interval);
    }
}

#[cfg(test)]
/// Unit tests for [`spawn_command_reader`] and [`CommandReceiver`].
mod tests {
    use std::io::Write;
    use std::time::Instant;

    use super::*;

    /// Polls `rx` until at least `expected` commands arrive or `timeout` hits.
    fn wait_for_commands(
        rx: &CommandReceiver,
        expected: usize,
    ) -> Vec<EngineCommand> {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut collected = Vec::new();
        while collected.len() < expected && Instant::now() < deadline {
            collected.extend(rx.try_drain());
            if collected.len() >= expected {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        collected
    }

    /// Creates a unique temporary file path under `std::env::temp_dir()`.
    fn temp_cmd_path(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!(
            "graph-engine-cmd-{name}-{}-{nanos}.ndjson",
            std::process::id(),
        ))
    }

    /// Verifies live tailing, malformed line tolerance, and truncation reset.
    #[test]
    fn tails_file_skips_bad_lines_and_handles_truncation() {
        let path = temp_cmd_path("tail");
        let rx = spawn_command_reader(path.clone(), Duration::from_millis(10))
            .expect("spawn reader");

        {
            let mut f =
                OpenOptions::new().append(true).open(&path).expect("open");
            writeln!(f, r#"{{"cmd":"set_active","id":"a"}}"#).unwrap();
            writeln!(f, "not valid json").unwrap();
            writeln!(f, r#"{{"cmd":"fit"}}"#).unwrap();
            f.flush().unwrap();
        }

        let batch1 = wait_for_commands(&rx, 2);
        assert_eq!(batch1.len(), 2);
        assert!(matches!(batch1[0], EngineCommand::SetActive { .. }));
        assert!(matches!(batch1[1], EngineCommand::Fit));

        // Truncate and write a new command.
        {
            let mut f = File::create(&path).expect("truncate");
            writeln!(f, r#"{{"cmd":"quit"}}"#).unwrap();
            f.flush().unwrap();
        }

        let batch2 = wait_for_commands(&rx, 1);
        assert_eq!(batch2.len(), 1);
        assert!(matches!(batch2[0], EngineCommand::Quit));

        drop(rx);
        let _ = fs::remove_file(&path);
    }
}
