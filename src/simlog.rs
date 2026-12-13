use anyhow::{Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum LogSeverity {
    Fatal,
    Error,
    Warning,
    Info,
}

impl LogSeverity {
    pub fn label(self) -> &'static str {
        match self {
            LogSeverity::Fatal => "FATAL",
            LogSeverity::Error => "ERROR",
            LogSeverity::Warning => "WARN",
            LogSeverity::Info => "INFO",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimLogEntry {
    pub line_no: usize,
    pub timestamp: Option<u64>,
    pub severity: LogSeverity,
    pub text: String,
}

pub struct SimLog {
    lines: Vec<SimLogEntry>,
    error_indices: Vec<usize>,
}

impl SimLog {
    pub fn empty() -> Self {
        Self {
            lines: Vec::new(),
            error_indices: Vec::new(),
        }
    }

    pub fn load_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        let raw = fs::read_to_string(path.as_ref())
            .with_context(|| format!("failed to read sim log: {}", path.as_ref().display()))?;
        Ok(Self::parse(&raw))
    }

    pub fn parse(raw: &str) -> Self {
        let re_time = Regex::new(
            r"(?i)(?:@\s*|T\s*=\s*|time\s*[:=]\s*|\[\s*)(\d+)\s*(?:ns|ps|us|ms|fs|s)?\b",
        )
        .unwrap();

        let mut lines = Vec::new();
        let mut error_indices = Vec::new();

        for (idx, line) in raw.lines().enumerate() {
            let upper = line.to_ascii_uppercase();
            let severity = if upper.contains("UVM_FATAL") || upper.contains("FATAL") {
                LogSeverity::Fatal
            } else if upper.contains("UVM_ERROR")
                || upper.contains("ERROR")
                || upper.contains("ASSERT")
                || upper.contains("FAIL")
            {
                LogSeverity::Error
            } else if upper.contains("UVM_WARNING") || upper.contains("WARN") {
                LogSeverity::Warning
            } else {
                LogSeverity::Info
            };

            let timestamp = re_time
                .captures(line)
                .and_then(|c| c.get(1))
                .and_then(|m| m.as_str().parse::<u64>().ok());

            let entry = SimLogEntry {
                line_no: idx + 1,
                timestamp,
                severity,
                text: line.to_string(),
            };
            if matches!(
                severity,
                LogSeverity::Fatal | LogSeverity::Error | LogSeverity::Warning
            ) {
                error_indices.push(lines.len());
            }
            lines.push(entry);
        }

        Self {
            lines,
            error_indices,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn lines(&self) -> &[SimLogEntry] {
        &self.lines
    }

    pub fn errors(&self) -> Vec<&SimLogEntry> {
        self.error_indices
            .iter()
            .filter_map(|&i| self.lines.get(i))
            .collect()
    }

    pub fn search(&self, pattern: &str, limit: usize) -> Vec<SimLogEntry> {
        let limit = if limit == 0 { 50 } else { limit };
        let pat = pattern.trim();
        let re = if pat.is_empty() {
            None
        } else {
            Regex::new(&format!("(?i){pat}")).ok()
        };
        let pat_lower = pat.to_ascii_lowercase();

        let mut out = Vec::new();
        for entry in &self.lines {
            let matched = if pat.is_empty() {
                true
            } else if let Some(ref r) = re {
                r.is_match(&entry.text)
            } else {
                entry.text.to_ascii_lowercase().contains(&pat_lower)
            };
            if matched {
                out.push(entry.clone());
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    pub fn nearby_errors(&self, cursor_time: u64, limit: usize) -> Vec<SimLogEntry> {
        let mut errs: Vec<&SimLogEntry> = self.errors();
        errs.sort_by_key(|e| {
            e.timestamp
                .map(|t| t.abs_diff(cursor_time))
                .unwrap_or(u64::MAX)
        });
        errs.into_iter().take(limit).cloned().collect()
    }

    pub fn lines_around_time(&self, cursor_time: u64, max_lines: usize) -> Vec<&SimLogEntry> {
        if self.lines.is_empty() {
            return Vec::new();
        }
        let max_lines = max_lines.max(1);
        let center = self
            .lines
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.timestamp.map(|t| (i, t.abs_diff(cursor_time))))
            .min_by_key(|(_, d)| *d)
            .map(|(i, _)| i)
            .unwrap_or(0);

        let half = max_lines / 2;
        let start = center.saturating_sub(half);
        let end = (start + max_lines).min(self.lines.len());
        let start = end.saturating_sub(max_lines);
        self.lines[start..end].iter().collect()
    }
}
