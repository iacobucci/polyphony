use crate::constants::MAX_LOG_ENTRIES;
use crate::storage::runtime_log_path;
use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::{LazyLock, Mutex};
use time::OffsetDateTime;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::prelude::*;
use tracing_subscriber::{EnvFilter, Registry};

static LOG_BUFFER: LazyLock<Mutex<LogBuffer>> = LazyLock::new(|| {
    Mutex::new(LogBuffer {
        entries: VecDeque::with_capacity(512),
        seq: 0,
    })
});

struct LogBuffer {
    entries: VecDeque<String>,
    seq: u64,
}

fn level_letter(level: &Level) -> char {
    match *level {
        Level::ERROR => 'E',
        Level::WARN => 'W',
        Level::INFO => 'I',
        Level::DEBUG => 'D',
        Level::TRACE => 'T',
    }
}

fn format_now() -> String {
    let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    format!("{:02}:{:02}:{:02}", now.hour(), now.minute(), now.second())
}

struct MessageVisitor(String);

impl tracing::field::Visit for MessageVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        } else if self.0.is_empty() {
            self.0 = format!("{}={value:?}", field.name());
        } else {
            self.0.push_str(&format!(" {}={value:?}", field.name()));
        }
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "message" {
            self.0 = value.to_string();
        } else if self.0.is_empty() {
            self.0 = format!("{}={value}", field.name());
        } else {
            self.0.push_str(&format!(" {}={value}", field.name()));
        }
    }
}

struct RingBufferLayer;

impl<S: Subscriber> Layer<S> for RingBufferLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let mut visitor = MessageVisitor(String::new());
        event.record(&mut visitor);

        let thread = std::thread::current();
        let tname = thread.name().unwrap_or("worker");
        let letter = level_letter(meta.level());
        let target = meta.target();
        let line = format!(
            "{} [{letter}] {target} ({tname}): {}",
            format_now(),
            visitor.0
        );

        push_line(line);
    }
}

pub fn push_line(line: String) {
    if let Ok(mut buf) = LOG_BUFFER.lock() {
        if buf.entries.len() >= MAX_LOG_ENTRIES {
            buf.entries.pop_front();
        }
        buf.entries.push_back(line.clone());
        buf.seq = buf.seq.wrapping_add(1);
    }
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(runtime_log_path())
    {
        let _ = writeln!(file, "{line}");
    }
}

pub fn init() {
    let filter = std::env::var("RUST_LOG")
        .ok()
        .or_else(|| {
            std::env::var("MONOPHONY_LOG_LEVELS").ok().map(|s| {
                let lower = s.to_lowercase();
                if lower.contains("debug") {
                    "polyphony=debug,warn".to_string()
                } else if lower.contains("info") {
                    "polyphony=info,warn".to_string()
                } else if lower.contains("warning") {
                    "polyphony=warn".to_string()
                } else {
                    "polyphony=error".to_string()
                }
            })
        })
        .unwrap_or_else(|| "polyphony=info,warn".to_string());

    let env_filter = EnvFilter::try_new(filter).unwrap_or_else(|_| EnvFilter::new("info"));

    let _ = Registry::default()
        .with(env_filter)
        .with(tracing_subscriber::fmt::layer().without_time().with_target(true))
        .with(RingBufferLayer)
        .try_init();
}

pub fn get_logs() -> (u64, Vec<String>) {
    if let Ok(buf) = LOG_BUFFER.lock() {
        (buf.seq, buf.entries.iter().cloned().collect())
    } else {
        (0, Vec::new())
    }
}

pub fn get_logs_text() -> String {
    get_logs().1.join("\n")
}

pub fn current_seq() -> u64 {
    LOG_BUFFER.lock().map(|b| b.seq).unwrap_or(0)
}

pub fn clear() {
    if let Ok(mut buf) = LOG_BUFFER.lock() {
        buf.entries.clear();
        buf.seq = buf.seq.wrapping_add(1);
    }
    let _ = std::fs::write(runtime_log_path(), b"");
}
