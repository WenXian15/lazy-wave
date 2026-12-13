use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use syntect::easy::HighlightLines;
use syntect::highlighting::{Style as SyntectStyle, ThemeSet};
use syntect::parsing::SyntaxSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RtlDriverMatch {
    pub file: String,
    pub line: usize,
    pub kind: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RtlSnippet {
    pub file: String,
    pub center_line: usize,
    pub start_line: usize,
    pub lines: Vec<(usize, String)>,
}

#[derive(Debug, Clone)]
pub struct HighlightedSpan {
    pub text: String,
    pub fg: (u8, u8, u8),
}

pub struct RtlIndex {
    root: Option<PathBuf>,
    files: Vec<PathBuf>,
    contents: HashMap<PathBuf, Vec<String>>,
    highlighted_cache: HashMap<PathBuf, Vec<Vec<HighlightedSpan>>>,
}

impl RtlIndex {
    pub fn empty() -> Self {
        Self {
            root: None,
            files: Vec::new(),
            contents: HashMap::new(),
            highlighted_cache: HashMap::new(),
        }
    }

    pub fn load_dir<P: AsRef<Path>>(dir: P) -> Self {
        let root = dir.as_ref().to_path_buf();
        let mut files = Vec::new();
        collect_rtl_files(&root, &mut files);
        files.sort();

        let ps = SyntaxSet::load_defaults_newlines();
        let ts = ThemeSet::load_defaults();
        let theme = ts
            .themes
            .get("base16-ocean.dark")
            .or_else(|| ts.themes.values().next());

        let mut contents = HashMap::new();
        let mut highlighted_cache = HashMap::new();

        for file in &files {
            if let Ok(raw) = fs::read_to_string(file) {
                let lines: Vec<String> = raw.lines().map(|l| l.to_string()).collect();
                let hl_lines = highlight_file_lines(&lines, &ps, theme);
                contents.insert(file.clone(), lines);
                highlighted_cache.insert(file.clone(), hl_lines);
            }
        }

        Self {
            root: Some(root),
            files,
            contents,
            highlighted_cache,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn files(&self) -> &[PathBuf] {
        &self.files
    }

    pub fn display_path(&self, path: &Path) -> String {
        if let Some(ref root) = self.root
            && let Ok(rel) = path.strip_prefix(root)
        {
            return rel.display().to_string();
        }
        path.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string())
    }

    pub fn resolve_file(&self, query: &str) -> Option<PathBuf> {
        let q = query.trim();
        for f in &self.files {
            if f.to_string_lossy() == q
                || self.display_path(f) == q
                || f.file_name().is_some_and(|n| n.to_string_lossy() == q)
                || f.to_string_lossy().ends_with(q)
            {
                return Some(f.clone());
            }
        }
        None
    }

    pub fn get_snippet(&self, file_query: &str, line: usize, radius: usize) -> Option<RtlSnippet> {
        let path = self.resolve_file(file_query)?;
        let lines = self.contents.get(&path)?;
        if lines.is_empty() {
            return None;
        }
        let center = line.clamp(1, lines.len());
        let start = center.saturating_sub(radius).max(1);
        let end = (center + radius).min(lines.len());
        let slice = (start..=end)
            .map(|ln| (ln, lines[ln - 1].clone()))
            .collect();
        Some(RtlSnippet {
            file: self.display_path(&path),
            center_line: center,
            start_line: start,
            lines: slice,
        })
    }

    pub fn highlighted_lines(&self, path: &Path) -> Option<&[Vec<HighlightedSpan>]> {
        self.highlighted_cache.get(path).map(|v| v.as_slice())
    }

    /// Lazily reads & highlights an external RTL file (e.g. a path resolved by Verdi NPI)
    /// and caches it inside this index for zero-cost redraws.
    pub fn ensure_file_loaded(&mut self, path: &Path) -> bool {
        if self.highlighted_cache.contains_key(path) {
            return true;
        }
        let Ok(raw) = fs::read_to_string(path) else {
            return false;
        };
        let lines: Vec<String> = raw.lines().map(|l| l.to_string()).collect();
        let ps = SyntaxSet::load_defaults_newlines();
        let ts = ThemeSet::load_defaults();
        let theme = ts
            .themes
            .get("base16-ocean.dark")
            .or_else(|| ts.themes.values().next());
        let hl = highlight_file_lines(&lines, &ps, theme);
        let pb = path.to_path_buf();
        if !self.files.contains(&pb) {
            self.files.push(pb.clone());
        }
        self.contents.insert(pb.clone(), lines);
        self.highlighted_cache.insert(pb, hl);
        true
    }

    /// Reads a snippet directly from disk if not in --rtl-dir (used with Verdi NPI paths).
    pub fn get_snippet_or_disk(
        &mut self,
        file_query: &str,
        line: usize,
        radius: usize,
    ) -> Option<RtlSnippet> {
        if let Some(snip) = self.get_snippet(file_query, line, radius) {
            return Some(snip);
        }
        let p = Path::new(file_query);
        if p.is_file() && self.ensure_file_loaded(p) {
            return self.get_snippet(file_query, line, radius);
        }
        None
    }

    pub fn find_drivers(&self, signal_query: &str) -> Vec<RtlDriverMatch> {
        let base = signal_query
            .trim()
            .rsplit('.')
            .next()
            .unwrap_or(signal_query)
            .split('[')
            .next()
            .unwrap_or(signal_query)
            .trim();
        if base.is_empty() {
            return Vec::new();
        }
        let esc = regex::escape(base);
        let re_assign = Regex::new(&format!(r"\bassign\s+{esc}\b")).ok();
        let re_nb = Regex::new(&format!(r"\b{esc}\s*(\[[^\]]*\])?\s*<=")).ok();
        let re_blk = Regex::new(&format!(r"\b{esc}\s*(\[[^\]]*\])?\s*=[^=]")).ok();
        let re_decl = Regex::new(&format!(
            r"\b(logic|reg|wire|input|output|inout|bit|int)\b[^;]*\b{esc}\b"
        ))
        .ok();
        let re_port = Regex::new(&format!(r"\.{esc}\s*\(")).ok();
        let re_ref = Regex::new(&format!(r"\b{esc}\b")).ok();

        let mut drivers = Vec::new();
        let mut decls = Vec::new();
        let mut refs = Vec::new();

        for path in &self.files {
            let Some(lines) = self.contents.get(path) else {
                continue;
            };
            let rel = self.display_path(path);
            for (idx, line) in lines.iter().enumerate() {
                let code = line.split("//").next().unwrap_or(line);
                if re_assign.as_ref().is_some_and(|r| r.is_match(code)) {
                    drivers.push(RtlDriverMatch {
                        file: rel.clone(),
                        line: idx + 1,
                        kind: "assign".to_string(),
                        text: line.trim().to_string(),
                    });
                } else if re_nb.as_ref().is_some_and(|r| r.is_match(code)) {
                    drivers.push(RtlDriverMatch {
                        file: rel.clone(),
                        line: idx + 1,
                        kind: "nonblocking_assign".to_string(),
                        text: line.trim().to_string(),
                    });
                } else if re_blk.as_ref().is_some_and(|r| r.is_match(code))
                    && !code.contains("if")
                    && !code.contains("while")
                {
                    drivers.push(RtlDriverMatch {
                        file: rel.clone(),
                        line: idx + 1,
                        kind: "blocking_assign".to_string(),
                        text: line.trim().to_string(),
                    });
                } else if re_decl.as_ref().is_some_and(|r| r.is_match(code)) {
                    decls.push(RtlDriverMatch {
                        file: rel.clone(),
                        line: idx + 1,
                        kind: "declaration".to_string(),
                        text: line.trim().to_string(),
                    });
                } else if re_port.as_ref().is_some_and(|r| r.is_match(code)) {
                    decls.push(RtlDriverMatch {
                        file: rel.clone(),
                        line: idx + 1,
                        kind: "port_binding".to_string(),
                        text: line.trim().to_string(),
                    });
                } else if re_ref.as_ref().is_some_and(|r| r.is_match(code)) && refs.len() < 15 {
                    refs.push(RtlDriverMatch {
                        file: rel.clone(),
                        line: idx + 1,
                        kind: "reference".to_string(),
                        text: line.trim().to_string(),
                    });
                }
            }
        }

        let mut all = drivers;
        all.extend(decls);
        if all.len() < 20 {
            all.extend(refs.into_iter().take(20 - all.len()));
        }
        all
    }
}

fn collect_rtl_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rtl_files(&path, out);
        } else if let Some(ext) = path.extension().and_then(|e| e.to_str())
            && matches!(ext.to_ascii_lowercase().as_str(), "sv" | "v" | "svh" | "vh")
        {
            out.push(path);
        }
    }
}

fn highlight_file_lines(
    lines: &[String],
    ps: &SyntaxSet,
    theme: Option<&syntect::highlighting::Theme>,
) -> Vec<Vec<HighlightedSpan>> {
    // Prefer Verilog syntax if present in syntect's bundle, otherwise use lightweight SV tokenizer
    let syntax = ps
        .find_syntax_by_extension("sv")
        .or_else(|| ps.find_syntax_by_extension("v"));

    if let (Some(syn), Some(th)) = (syntax, theme) {
        let mut h = HighlightLines::new(syn, th);
        return lines
            .iter()
            .map(|line| {
                let mut line_nl = line.clone();
                line_nl.push('\n');
                match h.highlight_line(&line_nl, ps) {
                    Ok(ranges) => ranges
                        .into_iter()
                        .map(|(style, text): (SyntectStyle, &str)| HighlightedSpan {
                            text: text.trim_end_matches('\n').to_string(),
                            fg: (style.foreground.r, style.foreground.g, style.foreground.b),
                        })
                        .collect(),
                    Err(_) => vec![HighlightedSpan {
                        text: line.clone(),
                        fg: (210, 210, 210),
                    }],
                }
            })
            .collect();
    }

    lines.iter().map(|line| sv_fallback_highlight(line)).collect()
}

fn sv_fallback_highlight(line: &str) -> Vec<HighlightedSpan> {
    const KW_COLOR: (u8, u8, u8) = (198, 120, 221); // purple
    const TYPE_COLOR: (u8, u8, u8) = (97, 175, 239); // blue
    const NUM_COLOR: (u8, u8, u8) = (209, 154, 102); // orange
    const COMMENT_COLOR: (u8, u8, u8) = (110, 125, 140); // dim gray
    const TEXT_COLOR: (u8, u8, u8) = (220, 223, 228);

    let (code, comment) = match line.find("//") {
        Some(idx) => (&line[..idx], Some(&line[idx..])),
        None => (line, None),
    };

    let mut spans = Vec::new();
    let mut buf = String::new();
    let flush_word = |word: &str, out: &mut Vec<HighlightedSpan>| {
        if word.is_empty() {
            return;
        }
        let fg = match word {
            "module" | "endmodule" | "always_ff" | "always_comb" | "always" | "assign"
            | "begin" | "end" | "if" | "else" | "case" | "endcase" | "for" | "posedge"
            | "negedge" | "return" | "localparam" | "parameter" | "generate" | "endgenerate" => {
                KW_COLOR
            }
            "logic" | "reg" | "wire" | "input" | "output" | "inout" | "bit" | "int"
            | "integer" => TYPE_COLOR,
            _ if word.chars().next().is_some_and(|c| c.is_ascii_digit()) => NUM_COLOR,
            _ => TEXT_COLOR,
        };
        out.push(HighlightedSpan {
            text: word.to_string(),
            fg,
        });
    };

    for ch in code.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '\'' {
            buf.push(ch);
        } else {
            flush_word(&buf, &mut spans);
            buf.clear();
            spans.push(HighlightedSpan {
                text: ch.to_string(),
                fg: TEXT_COLOR,
            });
        }
    }
    flush_word(&buf, &mut spans);

    if let Some(c) = comment {
        spans.push(HighlightedSpan {
            text: c.to_string(),
            fg: COMMENT_COLOR,
        });
    }
    spans
}
