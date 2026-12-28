use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use tracing_subscriber::prelude::*;
use tracing_subscriber::{reload, EnvFilter, Registry};

const MAX_LOG_LINES: usize = 1000;

pub type ReloadHandle = reload::Handle<EnvFilter, Registry>;

#[derive(Clone)]
pub struct LogBuffer {
    lines: Arc<Mutex<VecDeque<String>>>,
}

impl LogBuffer {
    pub fn new() -> Self {
        Self {
            lines: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_LOG_LINES))),
        }
    }

    pub fn push_line(&self, line: String) {
        if let Ok(mut guard) = self.lines.lock() {
            if guard.len() >= MAX_LOG_LINES {
                guard.pop_front();
            }
            guard.push_back(line);
        }
    }

    pub fn query(&self, limit: usize, keyword: Option<&str>, level: Option<&str>) -> Vec<String> {
        let guard = match self.lines.lock() {
            Ok(g) => g,
            Err(_) => return Vec::new(),
        };
        let kw = keyword
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty());
        let lv = level
            .map(|s| s.trim().to_uppercase())
            .filter(|s| !s.is_empty() && s != "ALL");

        let filtered: Vec<String> = guard
            .iter()
            .filter(|line| {
                if let Some(ref k) = kw {
                    if !line.to_lowercase().contains(k) {
                        return false;
                    }
                }
                if let Some(ref l) = lv {
                    if !line.contains(&format!(" {l} ")) {
                        return false;
                    }
                }
                true
            })
            .cloned()
            .collect();

        let cap = limit.clamp(1, MAX_LOG_LINES);
        if filtered.len() > cap {
            filtered[filtered.len() - cap..].to_vec()
        } else {
            filtered
        }
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.lines.lock() {
            guard.clear();
        }
    }
}

pub struct TeeWriter {
    buffer: LogBuffer,
    line_buf: Vec<u8>,
}

impl Write for TeeWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = io::stdout().write_all(buf);
        self.line_buf.extend_from_slice(buf);
        while let Some(pos) = self.line_buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = self.line_buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes)
                .trim_end_matches(['\r', '\n'])
                .to_string();
            if !line.is_empty() {
                self.buffer.push_line(line);
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stdout().flush()
    }
}

#[derive(Clone)]
struct BufferMakeWriter {
    buffer: LogBuffer,
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for BufferMakeWriter {
    type Writer = TeeWriter;

    fn make_writer(&'a self) -> Self::Writer {
        TeeWriter {
            buffer: self.buffer.clone(),
            line_buf: Vec::new(),
        }
    }
}

#[derive(Clone)]
pub struct LogManager {
    pub buffer: LogBuffer,
    reload_handle: ReloadHandle,
}

impl LogManager {
    pub fn init(initial_level: &str) -> Self {
        let buffer = LogBuffer::new();
        let filter_str = std::env::var("RUST_LOG")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| normalize_level(initial_level).to_string());

        let env_filter = EnvFilter::try_new(&filter_str).unwrap_or_else(|_| EnvFilter::new("info"));
        let (filter_layer, reload_handle) = reload::Layer::new(env_filter);

        let fmt_layer = tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(BufferMakeWriter {
                buffer: buffer.clone(),
            });

        tracing_subscriber::registry()
            .with(filter_layer)
            .with(fmt_layer)
            .init();

        Self {
            buffer,
            reload_handle,
        }
    }

    pub fn set_level(&self, level: &str) -> Result<String, String> {
        let normalized = validate_level(level)?;
        let new_filter = EnvFilter::try_new(normalized)
            .map_err(|e| format!("无效的日志级别 {normalized}: {e}"))?;
        self.reload_handle
            .reload(new_filter)
            .map_err(|e| format!("热更新日志级别失败: {e}"))?;
        tracing::info!("日志级别已动态切换为: {normalized}");
        Ok(normalized.to_string())
    }
}

pub fn validate_level(level: &str) -> Result<&'static str, String> {
    match level.trim().to_lowercase().as_str() {
        "error" => Ok("error"),
        "warn" => Ok("warn"),
        "info" => Ok("info"),
        "debug" => Ok("debug"),
        "trace" => Ok("trace"),
        other => Err(format!(
            "不支持的日志级别 '{other}'，可选值: error, warn, info, debug, trace"
        )),
    }
}

fn normalize_level(level: &str) -> &'static str {
    validate_level(level).unwrap_or("info")
}
