//! Dependency-free Chrome Trace Event recorder gated by `JUX_TRACE_CHROME`.
//!
//! When tracing is disabled every [`span`] call costs a single relaxed atomic
//! load and returns `None` without allocating or locking. When enabled, spans
//! emit complete (`"ph":"X"`) events into a minimal `{"traceEvents":[...]}`
//! document that Perfetto and `chrome://tracing` can open directly.

use std::env;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Process-wide fast path checked by [`span`] before any allocation or locking.
static ENABLED: AtomicBool = AtomicBool::new(false);
/// Shared writer for the single active trace session in this process.
static SINK: OnceLock<Mutex<TraceSink>> = OnceLock::new();
/// Session epoch used for lock-free timestamps on the enabled path.
static EPOCH: OnceLock<Instant> = OnceLock::new();
/// Source of stable, monotonically increasing thread identifiers for `tid`.
static NEXT_TID: AtomicU64 = AtomicU64::new(1);

std::thread_local! {
    static THREAD_ID: u64 = NEXT_TID.fetch_add(1, Ordering::Relaxed);
}

struct TraceSink {
    writer: BufWriter<File>,
    first_event: bool,
    closed: bool,
}

impl TraceSink {
    fn write_event(
        &mut self,
        ts: u64,
        dur: u64,
        tid: u64,
        category: &str,
        name: &str,
        arg: Option<&str>,
    ) -> io::Result<()> {
        if self.closed {
            return Ok(());
        }
        if self.first_event {
            self.first_event = false;
        } else {
            self.writer.write_all(b",")?;
        }
        self.writer.write_all(b"{\"name\":")?;
        write_json_string(&mut self.writer, name)?;
        self.writer.write_all(b",\"cat\":")?;
        write_json_string(&mut self.writer, category)?;
        write!(
            self.writer,
            ",\"ph\":\"X\",\"ts\":{ts},\"dur\":{dur},\"pid\":1,\"tid\":{tid}"
        )?;
        if let Some(arg) = arg {
            self.writer.write_all(b",\"args\":{\"detail\":")?;
            write_json_string(&mut self.writer, arg)?;
            self.writer.write_all(b"}")?;
        }
        self.writer.write_all(b"}")
    }

    fn write_counter(
        &mut self,
        ts: u64,
        tid: u64,
        category: &str,
        name: &str,
        value: u64,
    ) -> io::Result<()> {
        if self.closed {
            return Ok(());
        }
        if self.first_event {
            self.first_event = false;
        } else {
            self.writer.write_all(b",")?;
        }
        self.writer.write_all(b"{\"name\":")?;
        write_json_string(&mut self.writer, name)?;
        self.writer.write_all(b",\"cat\":")?;
        write_json_string(&mut self.writer, category)?;
        write!(
            self.writer,
            ",\"ph\":\"C\",\"ts\":{ts},\"pid\":1,\"tid\":{tid},\"args\":{{\"value\":{value}}}}}"
        )
    }
}

/// Active Chrome Trace recording session.
///
/// Dropping the session (or calling [`TraceSession::finish`]) flushes the
/// closing `]}\n` so the emitted file is valid Perfetto / `chrome://tracing`
/// JSON.
#[derive(Debug)]
pub struct TraceSession {
    active: bool,
}

impl TraceSession {
    /// Starts a trace session when `var` names a non-empty output path.
    ///
    /// # Errors
    /// Returns an I/O error if the trace file cannot be created or initialized.
    pub fn init_from_env(var: &str) -> io::Result<Option<Self>> {
        let Some(path) = env::var_os(var) else {
            return Ok(None);
        };
        if path.is_empty() {
            return Ok(None);
        }
        Self::start(Path::new(&path)).map(Some)
    }

    fn start(path: &Path) -> io::Result<Self> {
        if SINK.get().is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "trace session already initialized",
            ));
        }
        let file = File::create(path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("failed to create trace file `{}`: {error}", path.display()),
            )
        })?;
        let mut writer = BufWriter::new(file);
        writer.write_all(b"{\"traceEvents\":[")?;
        writer.flush()?;
        let sink = TraceSink {
            writer,
            first_event: true,
            closed: false,
        };
        SINK.set(Mutex::new(sink)).map_err(|_| {
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                "trace session already initialized",
            )
        })?;
        let _ = EPOCH.set(Instant::now());
        ENABLED.store(true, Ordering::Release);
        Ok(Self { active: true })
    }

    /// Stops recording and flushes the closing JSON bracket.
    ///
    /// # Errors
    /// Returns an I/O error if flushing the trace file fails.
    ///
    /// # Panics
    /// Panics if another thread panicked while holding the trace writer lock.
    pub fn finish(mut self) -> io::Result<()> {
        self.close()
    }

    fn close(&mut self) -> io::Result<()> {
        if !self.active {
            return Ok(());
        }
        self.active = false;
        ENABLED.store(false, Ordering::Release);
        let Some(sink) = SINK.get() else {
            return Ok(());
        };
        let mut sink = sink.lock().expect("trace sink lock poisoned");
        if sink.closed {
            return Ok(());
        }
        sink.closed = true;
        sink.writer.write_all(b"]}\n")?;
        sink.writer.flush()
    }
}

impl Drop for TraceSession {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// Initializes a trace session from the `JUX_TRACE_CHROME` environment variable.
///
/// # Errors
/// Returns an I/O error if the variable is set to a path that cannot be opened.
pub fn init_from_env() -> io::Result<Option<TraceSession>> {
    TraceSession::init_from_env("JUX_TRACE_CHROME")
}

/// Returns whether trace recording is currently active.
#[inline]
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// A started complete (`"ph":"X"`) Chrome Trace event that ends when dropped.
#[derive(Debug)]
#[must_use = "the span is recorded only while this guard is alive"]
pub struct SpanGuard {
    category: &'static str,
    name: &'static str,
    ts: u64,
    started: Instant,
    tid: u64,
    arg: Option<String>,
}

fn timestamp(started: Instant) -> Option<u64> {
    EPOCH.get().map(|epoch| micros_between(*epoch, started))
}

/// Starts a complete trace event when recording is enabled.
///
/// Returns `None` immediately, without touching thread-local state or the
/// shared writer lock, when recording is disabled.
///
/// # Panics
/// Panics if another thread panicked while holding the trace writer lock.
#[inline]
pub fn span(category: &'static str, name: &'static str) -> Option<SpanGuard> {
    if !ENABLED.load(Ordering::Relaxed) {
        return None;
    }
    let started = Instant::now();
    let ts = timestamp(started)?;
    Some(SpanGuard {
        category,
        name,
        ts,
        started,
        tid: current_tid(),
        arg: None,
    })
}

/// Starts a complete trace event carrying a lazily computed detail string.
///
/// The detail closure is evaluated only when recording is enabled, keeping the
/// disabled fast path at one atomic load with zero allocation.
///
/// # Panics
/// Panics if another thread panicked while holding the trace writer lock.
#[inline]
pub fn span_with_arg(
    category: &'static str,
    name: &'static str,
    detail: impl FnOnce() -> String,
) -> Option<SpanGuard> {
    if !ENABLED.load(Ordering::Relaxed) {
        return None;
    }
    let arg = detail();
    let started = Instant::now();
    let ts = timestamp(started)?;
    Some(SpanGuard {
        category,
        name,
        ts,
        started,
        tid: current_tid(),
        arg: Some(arg),
    })
}

/// Records a Chrome Trace counter (`"ph":"C"`) when recording is enabled.
///
/// Counter values are cumulative snapshots such as RSS bytes or query counts.
/// When recording is disabled this performs one atomic load and no allocation.
///
/// # Panics
/// Panics if another thread panicked while holding the trace writer lock.
#[inline]
pub fn counter(category: &'static str, name: &'static str, value: u64) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let ts = timestamp(Instant::now());
    let Some(ts) = ts else {
        return;
    };
    let Some(sink) = SINK.get() else {
        return;
    };
    let mut sink = sink.lock().expect("trace sink lock poisoned");
    let _ = sink.write_counter(ts, current_tid(), category, name, value);
}

impl Drop for SpanGuard {
    fn drop(&mut self) {
        let dur = micros_since(self.started);
        let Some(sink) = SINK.get() else {
            return;
        };
        let mut sink = sink.lock().expect("trace sink lock poisoned");
        let _ = sink.write_event(
            self.ts,
            dur,
            self.tid,
            self.category,
            self.name,
            self.arg.as_deref(),
        );
    }
}

fn current_tid() -> u64 {
    THREAD_ID.with(|tid| *tid)
}

fn micros_between(epoch: Instant, instant: Instant) -> u64 {
    micros(instant.saturating_duration_since(epoch))
}

fn micros_since(started: Instant) -> u64 {
    micros(started.elapsed())
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

fn write_json_string(writer: &mut impl Write, value: &str) -> io::Result<()> {
    writer.write_all(b"\"")?;
    for byte in value.bytes() {
        match byte {
            b'"' => writer.write_all(b"\\\"")?,
            b'\\' => writer.write_all(b"\\\\")?,
            b'\n' => writer.write_all(b"\\n")?,
            b'\r' => writer.write_all(b"\\r")?,
            b'\t' => writer.write_all(b"\\t")?,
            0x08 => writer.write_all(b"\\b")?,
            0x0c => writer.write_all(b"\\f")?,
            0x00..=0x1f => write!(writer, "\\u{byte:04x}")?,
            _ => writer.write_all(&[byte])?,
        }
    }
    writer.write_all(b"\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn records_valid_chrome_trace_and_stays_disabled_when_unset() {
        assert!(
            TraceSession::init_from_env("JUX_TRACE_CHROME_TEST_UNSET")
                .expect("an unset variable is not an error")
                .is_none()
        );
        assert!(!enabled());
        assert!(span("cli", "disabled").is_none());

        let path = env::temp_dir().join(format!(
            "jux-trace-unit-{}-{}.json",
            std::process::id(),
            NEXT_TID.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_file(&path);
        let called = std::cell::Cell::new(false);
        assert!(
            span_with_arg("cli", "disabled-detail", || {
                called.set(true);
                "never".to_owned()
            })
            .is_none()
        );
        assert!(!called.get(), "disabled detail closure must not run");
        counter("memory", "rss_bytes", 7);
        let session = TraceSession::start(&path).expect("start trace session");
        assert!(enabled());
        {
            let _event = span("cat\"egory", "na\nme").expect("enabled span");
        }
        {
            let _event = span_with_arg("cli", "with-arg", || "detail\"x".to_owned())
                .expect("enabled detail span");
        }
        counter("memory", "rss_bytes", 123);
        session.finish().expect("flush trace");
        assert!(!enabled());
        assert!(span("cli", "after-finish").is_none());

        let text = fs::read_to_string(&path).expect("read trace file");
        let _ = fs::remove_file(&path);
        assert!(text.starts_with("{\"traceEvents\":["), "{text}");
        assert!(text.ends_with("]}\n"), "{text}");
        assert!(text.contains("\"cat\":\"cat\\\"egory\""), "{text}");
        assert!(text.contains("\"name\":\"na\\nme\""), "{text}");
        assert!(text.contains("\"ph\":\"X\""), "{text}");
        assert!(
            text.contains("\"args\":{\"detail\":\"detail\\\"x\"}"),
            "{text}"
        );
        assert!(text.contains("\"ph\":\"C\""), "{text}");
        assert!(text.contains("\"args\":{\"value\":123}"), "{text}");
    }
}
