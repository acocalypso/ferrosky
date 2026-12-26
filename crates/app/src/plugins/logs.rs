// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Plugin output logs: `<logs>/plugins/<id>.log`, rotated at a size limit with a fixed number of
//! old files (`<id>.log.1`, `<id>.log.2`), and the rate-limited `plugin.log` events.
//!
//! Lines are written by one plain thread per plugin, fed through a bounded queue; when the queue
//! is full, lines are dropped and counted, so a chatty plugin never blocks the daemon.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ferrosky_proto::plugin::{PluginLogEvent, PluginLogStream};
use parking_lot::Mutex;
use tokio::io::{AsyncBufRead, AsyncBufReadExt};
use tokio::sync::mpsc;

use super::PluginEvent;
use ferrosky_core::bus::Emitter;

/// Longest line kept; the rest of a longer line is dropped.
pub const MAX_LINE: usize = 4096;
/// Lines queued for the writer thread before new lines are dropped.
const QUEUE: usize = 1024;
/// Most lines returned by [`tail`].
pub const MAX_TAIL: usize = 5000;

/// Path of a plugin's current log file.
#[must_use]
pub fn log_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.log"))
}

fn rotated(path: &Path, n: usize) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(format!(".{n}"));
    PathBuf::from(s)
}

/// Writes lines to a plugin log through a bounded queue and a writer thread.
#[derive(Clone)]
pub(crate) struct LogSink {
    tx: mpsc::Sender<String>,
    dropped: Arc<AtomicU64>,
}

impl LogSink {
    /// Start the writer thread for `path`, rotating at `max_bytes` and keeping `keep` old files.
    pub(crate) fn open(path: PathBuf, max_bytes: u64, keep: usize) -> Self {
        let (tx, mut rx) = mpsc::channel::<String>(QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        let lost = dropped.clone();
        let spawned = std::thread::Builder::new()
            .name("plugin-log".into())
            .spawn(move || {
                let mut w = RotatingWriter::new(path, max_bytes, keep);
                while let Some(line) = rx.blocking_recv() {
                    let n = lost.swap(0, Ordering::Relaxed);
                    if n > 0 {
                        w.write_line(&format!("[ferroskyd] {n} lines dropped (log queue full)"));
                    }
                    w.write_line(&line);
                }
                w.flush();
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "could not start the plugin log writer");
        }
        Self { tx, dropped }
    }

    /// Queue a line (prefixed with the time); dropped and counted when the queue is full.
    pub(crate) fn line(&self, stream: &str, text: &str) {
        let now = jiff::Timestamp::now();
        let line = format!("{now:.3} {stream} | {text}");
        if self.tx.try_send(line).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Appends lines to a file and rotates it at a size limit.
pub(crate) struct RotatingWriter {
    path: PathBuf,
    max_bytes: u64,
    keep: usize,
    file: Option<File>,
    size: u64,
}

impl RotatingWriter {
    pub(crate) fn new(path: PathBuf, max_bytes: u64, keep: usize) -> Self {
        Self {
            path,
            max_bytes: max_bytes.max(1024),
            keep,
            file: None,
            size: 0,
        }
    }

    fn open(&mut self) -> io::Result<&mut File> {
        if self.file.is_none() {
            if let Some(parent) = self.path.parent() {
                fs::create_dir_all(parent)?;
            }
            let f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
            self.size = f.metadata()?.len();
            self.file = Some(f);
        }
        self.file
            .as_mut()
            .ok_or_else(|| io::Error::other("log file not open"))
    }

    fn rotate(&mut self) -> io::Result<()> {
        if let Some(mut f) = self.file.take() {
            f.flush()?;
        }
        if self.keep == 0 {
            fs::remove_file(&self.path).or_else(ignore_missing)?;
        } else {
            fs::remove_file(rotated(&self.path, self.keep)).or_else(ignore_missing)?;
            for n in (1..self.keep).rev() {
                let from = rotated(&self.path, n);
                if from.exists() {
                    fs::rename(&from, rotated(&self.path, n + 1))?;
                }
            }
            fs::rename(&self.path, rotated(&self.path, 1)).or_else(ignore_missing)?;
        }
        self.size = 0;
        Ok(())
    }

    /// Write one line; I/O errors are logged once per failure and otherwise ignored.
    pub(crate) fn write_line(&mut self, line: &str) {
        let result = (|| -> io::Result<()> {
            let len = line.len() as u64 + 1;
            self.open()?;
            if self.size > 0 && self.size + len > self.max_bytes {
                self.rotate()?;
            }
            let f = self.open()?;
            f.write_all(line.as_bytes())?;
            f.write_all(b"\n")?;
            self.size += len;
            Ok(())
        })();
        if let Err(error) = result {
            tracing::warn!(%error, path = %self.path.display(), "could not write the plugin log");
            self.file = None;
        }
    }

    pub(crate) fn flush(&mut self) {
        if let Some(f) = self.file.as_mut() {
            let _ = f.flush();
        }
    }
}

fn ignore_missing(e: io::Error) -> io::Result<()> {
    if e.kind() == io::ErrorKind::NotFound {
        Ok(())
    } else {
        Err(e)
    }
}

/// The last `n` lines (at most [`MAX_TAIL`]) of a plugin log, oldest first, including the most
/// recent rotated file when the current one has fewer lines. Blocking.
pub fn tail(dir: &Path, id: &str, n: usize) -> io::Result<Vec<String>> {
    let n = n.min(MAX_TAIL);
    if n == 0 {
        return Ok(Vec::new());
    }
    let path = log_path(dir, id);
    let mut lines = read_tail(&path, n)?;
    if lines.len() < n {
        let mut older = read_tail(&rotated(&path, 1), n - lines.len())?;
        older.append(&mut lines);
        lines = older;
    }
    Ok(lines)
}

/// Reads at most the last 8 MiB of a file and returns its last `n` lines.
fn read_tail(path: &Path, n: usize) -> io::Result<Vec<String>> {
    const WINDOW: u64 = 8 * 1024 * 1024;
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let len = f.metadata()?.len();
    let start = len.saturating_sub(WINDOW);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.take(WINDOW).read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let mut all: Vec<&str> = text.lines().collect();
    if start > 0 && !all.is_empty() {
        // The first line is probably cut.
        all.remove(0);
    }
    let skip = all.len().saturating_sub(n);
    Ok(all[skip..].iter().map(|s| (*s).to_owned()).collect())
}

/// Per-plugin limit of `plugin.log` events per second.
pub(crate) struct EventLimiter {
    per_s: u32,
    state: Mutex<(Instant, u32, u32)>,
}

impl EventLimiter {
    pub(crate) fn new(per_s: u32) -> Self {
        Self {
            per_s,
            state: Mutex::new((Instant::now(), 0, 0)),
        }
    }

    /// `Some(dropped since the last allowed event)` when an event may be sent now.
    pub(crate) fn admit(&self) -> Option<u32> {
        let mut st = self.state.lock();
        let now = Instant::now();
        if now.duration_since(st.0) >= Duration::from_secs(1) {
            st.0 = now;
            st.1 = 0;
        }
        if st.1 < self.per_s {
            st.1 += 1;
            Some(std::mem::take(&mut st.2))
        } else {
            st.2 = st.2.saturating_add(1);
            None
        }
    }
}

/// Reads lines (bounded to [`MAX_LINE`]) from a child output stream into the log sink and the
/// rate-limited `plugin.log` events until end of file.
pub(crate) async fn pump<R: AsyncBufRead + Unpin>(
    mut reader: R,
    stream: PluginLogStream,
    id: String,
    sink: LogSink,
    limiter: Arc<EventLimiter>,
    events: Emitter<PluginEvent>,
) {
    let name = match stream {
        PluginLogStream::Stdout => "stdout",
        PluginLogStream::Stderr => "stderr",
    };
    let mut line = Vec::with_capacity(256);
    loop {
        match read_line_bounded(&mut reader, &mut line, MAX_LINE).await {
            Ok(false) => break,
            Ok(true) => {
                let text = String::from_utf8_lossy(&line);
                let text = text.trim_end_matches(['\r', '\n']);
                sink.line(name, text);
                if let Some(dropped) = limiter.admit() {
                    events.emit(PluginEvent::Log(PluginLogEvent {
                        id: id.clone(),
                        stream,
                        line: text.to_owned(),
                        dropped,
                    }));
                }
            }
            Err(error) => {
                tracing::debug!(%error, plugin = %id, "plugin output closed");
                break;
            }
        }
    }
}

/// Reads one line into `out` (without the newline), keeping at most `max` bytes and discarding
/// the rest of a longer line. Returns `false` at end of input with nothing read.
pub(crate) async fn read_line_bounded<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max: usize,
) -> io::Result<bool> {
    out.clear();
    let mut any = false;
    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            return Ok(any);
        }
        any = true;
        let (chunk, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (&buf[..i], i + 1),
            None => (buf, buf.len()),
        };
        let room = max.saturating_sub(out.len());
        out.extend_from_slice(&chunk[..chunk.len().min(room)]);
        let found = done > chunk.len();
        reader.consume(done);
        if found {
            return Ok(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_keeps_two_old_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = log_path(dir.path(), "demo");
        let mut w = RotatingWriter::new(path.clone(), 1024, 2);
        let line = "x".repeat(99);
        for _ in 0..50 {
            w.write_line(&line);
        }
        w.flush();
        assert!(fs::metadata(&path).unwrap().len() <= 1024);
        assert!(rotated(&path, 1).exists());
        assert!(rotated(&path, 2).exists());
        assert!(!rotated(&path, 3).exists());
        let lines = tail(dir.path(), "demo", 15).unwrap();
        assert_eq!(lines.len(), 15);
        assert!(lines.iter().all(|l| l == &line));
    }

    #[tokio::test]
    async fn bounded_lines() {
        let data = format!("short\n{}\nend", "y".repeat(10_000));
        let mut r = tokio::io::BufReader::with_capacity(64, data.as_bytes());
        let mut out = Vec::new();
        assert!(read_line_bounded(&mut r, &mut out, 100).await.unwrap());
        assert_eq!(out, b"short");
        assert!(read_line_bounded(&mut r, &mut out, 100).await.unwrap());
        assert_eq!(out.len(), 100);
        assert!(read_line_bounded(&mut r, &mut out, 100).await.unwrap());
        assert_eq!(out, b"end");
        assert!(!read_line_bounded(&mut r, &mut out, 100).await.unwrap());
    }

    #[test]
    fn limiter_counts_drops() {
        let l = EventLimiter::new(2);
        assert_eq!(l.admit(), Some(0));
        assert_eq!(l.admit(), Some(0));
        assert_eq!(l.admit(), None);
        assert_eq!(l.admit(), None);
        l.state.lock().0 = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        assert_eq!(l.admit(), Some(2));
    }
}
