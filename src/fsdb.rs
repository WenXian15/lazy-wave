use crate::wave::SignalMeta;
use anyhow::{Context, Result, anyhow};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub const BRIDGE_LINE_PREFIX: &str = "@@LW_JSON@@";
pub const DEFAULT_WINDOW_MAX_CHANGES: usize = 50_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsdbScopeEntry {
    pub full_path: String,
    pub name: String,
    pub depth: usize,
    pub signal_count: usize,
    pub child_scope_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsdbVarEntry {
    pub idcode: u64,
    pub full_path: String,
    pub name: String,
    pub display_name: String,
    pub scope: String,
    pub width: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FsdbOpenResponse {
    pub ok: bool,
    pub error: Option<String>,
    #[serde(default)]
    pub timescale: String,
    #[serde(default)]
    pub time_unit: String,
    #[serde(default)]
    pub min_time: u64,
    #[serde(default)]
    pub max_time: u64,
    #[serde(default)]
    pub scopes: Vec<FsdbScopeEntry>,
    #[serde(default)]
    pub vars: Vec<FsdbVarEntry>,
    /// Compact tuple payload: `[parent_idx, name, signal_count, child_scope_count]`
    #[serde(default)]
    pub scopes_c: Vec<(i32, String, usize, usize)>,
    /// Compact tuple payload: `[idcode, scope_idx, name, lbit, rbit]`
    #[serde(default)]
    pub vars_c: Vec<(u64, i32, String, i32, i32)>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FsdbSignalData {
    pub idcode: u64,
    #[serde(default)]
    pub covered_start: Option<u64>,
    #[serde(default)]
    pub covered_end: Option<u64>,
    #[serde(default)]
    pub truncated: bool,
    /// Ordered list of (timestamp, 4-state bitstring) transitions.
    pub changes: Vec<(u64, String)>,
}

#[derive(Debug, Clone)]
struct CachedFsdbSignal {
    changes: Vec<(u64, String)>,
    covered_start: u64,
    covered_end: u64,
    last_req_start: u64,
    last_req_end: u64,
    truncated: bool,
}

impl CachedFsdbSignal {
    fn covers(&self, req_start: u64, req_end: u64) -> bool {
        if !self.truncated && self.covered_start <= req_start && self.covered_end >= req_end {
            return true;
        }
        if self.truncated {
            if req_start >= self.covered_start && req_end <= self.covered_end {
                return true;
            }
            // Avoid re-querying on every redraw when zoomed out wider than the transition cap
            if req_start == self.last_req_start && req_end == self.last_req_end {
                return true;
            }
            if req_start == self.covered_start
                && req_end >= self.covered_end
                && req_start == self.last_req_start
            {
                return true;
            }
        }
        false
    }
}

#[derive(Debug, Clone)]
pub struct FsdbVarCompact {
    pub idcode: u64,
    pub scope_idx: i32,
    pub name: String,
    pub lbit: i32,
    pub rbit: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FsdbLoadResponse {
    pub ok: bool,
    pub error: Option<String>,
    #[serde(default)]
    pub signals: Vec<FsdbSignalData>,
}

pub struct FsdbBackend {
    path: PathBuf,
    bridge_bin: PathBuf,
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    timescale: String,
    time_unit: String,
    min_time: u64,
    max_time: u64,
    scopes: Vec<FsdbScopeEntry>,
    scope_path_to_idx: HashMap<String, usize>,
    scope_to_vars: Vec<Vec<usize>>,
    root_vars: Vec<usize>,
    vars: Vec<FsdbVarCompact>,
    loaded: HashMap<u64, CachedFsdbSignal>,
    load_requests: usize,
}

impl FsdbBackend {
    pub fn open<P: AsRef<Path>>(path: P, explicit_bridge: Option<&Path>) -> Result<Self> {
        let path_buf = path.as_ref().to_path_buf();
        let bridge_bin = resolve_bridge_binary(explicit_bridge)?;

        let mut cmd = Command::new(&bridge_bin);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        if let Some(ld_path) = build_verdi_ld_library_path() {
            cmd.env("LD_LIBRARY_PATH", ld_path);
        }

        let mut child = cmd.spawn().with_context(|| {
            format!(
                "failed to launch FSDB bridge '{}'",
                bridge_bin.display()
            )
        })?;

        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("failed to open FSDB bridge stdin"))?;
        let stdout_pipe = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("failed to open FSDB bridge stdout"))?;
        let mut stdout = BufReader::new(stdout_pipe);

        let open_req = serde_json::json!({
            "op": "open",
            "path": path_buf.to_string_lossy(),
        });
        let resp: FsdbOpenResponse = send_request(&mut stdin, &mut stdout, &open_req)?;
        if !resp.ok {
            let _ = child.kill();
            return Err(anyhow!(
                "FSDB bridge failed to open '{}': {}",
                path_buf.display(),
                resp.error.unwrap_or_else(|| "unknown error".to_string())
            ));
        }

        let (scopes, scope_path_to_idx, scope_to_vars, root_vars, vars) =
            if !resp.scopes_c.is_empty() || !resp.vars_c.is_empty() {
                decode_compact_tree(resp.scopes_c, resp.vars_c)
            } else {
                index_legacy_tree(resp.scopes, resp.vars)
            };

        let timescale = if resp.timescale.is_empty() {
            "1ns".to_string()
        } else {
            resp.timescale
        };
        let time_unit = if resp.time_unit.is_empty() {
            infer_unit_from_timescale(&timescale).to_string()
        } else {
            resp.time_unit
        };

        Ok(Self {
            path: path_buf,
            bridge_bin,
            child,
            stdin,
            stdout,
            timescale,
            time_unit,
            min_time: resp.min_time,
            max_time: resp.max_time,
            scopes,
            scope_path_to_idx,
            scope_to_vars,
            root_vars,
            vars,
            loaded: HashMap::new(),
            load_requests: 0,
        })
    }

    pub fn reload(&mut self) -> Result<()> {
        let prev_paths: Vec<String> = self
            .vars
            .iter()
            .enumerate()
            .filter(|(_, v)| self.loaded.contains_key(&v.idcode))
            .map(|(idx, _)| self.var_full_path(idx))
            .collect();
        let fresh = Self::open(&self.path, Some(&self.bridge_bin))?;
        *self = fresh;
        let ids: Vec<u64> = prev_paths
            .iter()
            .filter_map(|p| self.lookup_exact_idx(p).map(|i| self.vars[i].idcode))
            .collect();
        if !ids.is_empty() {
            self.load_idcodes(&ids)?;
        }
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn timescale_str(&self) -> &str {
        &self.timescale
    }

    pub fn time_unit_suffix(&self) -> &str {
        &self.time_unit
    }

    pub fn time_range(&self) -> (u64, u64) {
        (self.min_time, self.max_time)
    }

    pub fn scopes(&self) -> &[FsdbScopeEntry] {
        &self.scopes
    }

    pub fn var_count(&self) -> usize {
        self.vars.len()
    }

    fn scope_path_of(&self, scope_idx: i32) -> &str {
        if scope_idx >= 0 && (scope_idx as usize) < self.scopes.len() {
            &self.scopes[scope_idx as usize].full_path
        } else {
            ""
        }
    }

    pub fn var_full_path(&self, idx: usize) -> String {
        let v = &self.vars[idx];
        let sc = self.scope_path_of(v.scope_idx);
        if sc.is_empty() {
            v.name.clone()
        } else {
            format!("{sc}.{}", v.name)
        }
    }

    pub fn var_to_meta(&self, idx: usize) -> SignalMeta {
        let v = &self.vars[idx];
        let sc = self.scope_path_of(v.scope_idx);
        let full_path = if sc.is_empty() {
            v.name.clone()
        } else {
            format!("{sc}.{}", v.name)
        };
        let width = ((v.lbit as i64 - v.rbit as i64).unsigned_abs() as u32)
            .saturating_add(1)
            .max(1);
        let display_name = if width > 1 {
            format!("{}[{}:{}]", v.name, v.lbit, v.rbit)
        } else {
            v.name.clone()
        };
        SignalMeta {
            full_path,
            name: v.name.clone(),
            display_name,
            scope: sc.to_string(),
            width,
            signal_ref: None,
            fsdb_idcode: Some(v.idcode),
        }
    }

    /// O(1) scope lookup + scan only within that scope's own variables.
    pub fn lookup_exact_idx(&self, full_path: &str) -> Option<usize> {
        if let Some((scope, leaf)) = full_path.rsplit_once('.') {
            let &sidx = self.scope_path_to_idx.get(scope)?;
            return self.scope_to_vars[sidx]
                .iter()
                .copied()
                .find(|&vi| self.vars[vi].name == leaf);
        }
        self.root_vars
            .iter()
            .copied()
            .find(|&vi| self.vars[vi].name == full_path)
    }

    pub fn lookup_exact_meta(&self, full_path: &str) -> Option<SignalMeta> {
        self.lookup_exact_idx(full_path).map(|i| self.var_to_meta(i))
    }

    /// O(signals_in_scope) retrieval with zero scanning of the rest of the design.
    pub fn vars_in_scope(&self, scope_path: &str) -> Vec<SignalMeta> {
        let Some(&sidx) = self.scope_path_to_idx.get(scope_path) else {
            return Vec::new();
        };
        self.scope_to_vars[sidx]
            .iter()
            .map(|&vi| self.var_to_meta(vi))
            .collect()
    }

    /// Zero-allocation signal search across FSDB variables; constructs `SignalMeta` only for hits.
    pub fn search_vars(&self, pattern: &str, scope: Option<&str>, limit: usize) -> Vec<SignalMeta> {
        let limit = if limit == 0 { 50 } else { limit };
        let scope_clean = scope.map(str::trim).filter(|s| !s.is_empty());
        let scope_prefix = scope_clean.map(|s| format!("{s}."));
        let pat = pattern.trim();
        let regex = if pat.is_empty() {
            None
        } else {
            Regex::new(&format!("(?i){pat}")).ok()
        };
        let pat_lower = pat.to_ascii_lowercase();
        let pat_has_dot = pat.contains('.');

        // Fast path: exact leaf scope with no child scopes — scan ONLY that scope!
        if let Some(sc) = scope_clean
            && let Some(&sidx) = self.scope_path_to_idx.get(sc)
            && self.scopes[sidx].child_scope_count == 0
        {
            let mut results = Vec::new();
            for &vi in &self.scope_to_vars[sidx] {
                if self.var_matches_pattern(vi, pat, &pat_lower, regex.as_ref(), pat_has_dot) {
                    results.push(self.var_to_meta(vi));
                    if results.len() >= limit {
                        break;
                    }
                }
            }
            return results;
        }

        // General scan: iterate by scope so non-matching scopes are skipped in O(1)
        let mut results = Vec::new();
        for (sidx, sc) in self.scopes.iter().enumerate() {
            if let Some(sc_filter) = scope_clean
                && sc.full_path != sc_filter
                && !sc
                    .full_path
                    .starts_with(scope_prefix.as_deref().unwrap_or(""))
            {
                continue;
            }
            let scope_matches_pat = !pat.is_empty()
                && !pat_has_dot
                && match &regex {
                    Some(re) => re.is_match(&sc.full_path),
                    None => sc.full_path.to_ascii_lowercase().contains(&pat_lower),
                };

            for &vi in &self.scope_to_vars[sidx] {
                let hit = if pat.is_empty() || scope_matches_pat {
                    true
                } else {
                    self.var_matches_pattern(vi, pat, &pat_lower, regex.as_ref(), pat_has_dot)
                };
                if hit {
                    results.push(self.var_to_meta(vi));
                    if results.len() >= limit {
                        return results;
                    }
                }
            }
        }
        for &vi in &self.root_vars {
            if scope_clean.is_none()
                && (pat.is_empty()
                    || self.var_matches_pattern(vi, pat, &pat_lower, regex.as_ref(), pat_has_dot))
            {
                results.push(self.var_to_meta(vi));
                if results.len() >= limit {
                    break;
                }
            }
        }
        results
    }

    fn var_matches_pattern(
        &self,
        vi: usize,
        pat: &str,
        pat_lower: &str,
        regex: Option<&Regex>,
        pat_has_dot: bool,
    ) -> bool {
        if pat.is_empty() {
            return true;
        }
        let v = &self.vars[vi];
        if !pat_has_dot {
            let name_hit = match regex {
                Some(re) => re.is_match(&v.name),
                None => v.name.to_ascii_lowercase().contains(pat_lower),
            };
            if name_hit {
                return true;
            }
            return false;
        }
        let full = self.var_full_path(vi);
        match regex {
            Some(re) => re.is_match(&full),
            None => full.to_ascii_lowercase().contains(pat_lower),
        }
    }

    /// Global suffix/leaf resolver without allocating `SignalMeta` for non-matching vars.
    pub fn resolve_suffix_meta(&self, q_no_range: &str, dot_suffix: &str) -> Option<SignalMeta> {
        let mut best: Option<(usize, usize)> = None; // (var_idx, full_path_len)
        let q_leaf = q_no_range.rsplit('.').next().unwrap_or(q_no_range);
        let q_scope_suffix = q_no_range.rsplit_once('.').map(|(s, _)| s);

        for (vi, v) in self.vars.iter().enumerate() {
            if v.name != q_leaf {
                continue;
            }
            let sc = self.scope_path_of(v.scope_idx);
            let matched = match q_scope_suffix {
                None => true,
                Some(sc_suf) => {
                    sc == sc_suf
                        || (sc.len() > sc_suf.len()
                            && sc.ends_with(sc_suf)
                            && sc.as_bytes()[sc.len() - sc_suf.len() - 1] == b'.')
                }
            };
            if !matched {
                // Also double-check against dot_suffix just in case
                let full_len = if sc.is_empty() {
                    v.name.len()
                } else {
                    sc.len() + 1 + v.name.len()
                };
                if full_len < dot_suffix.len() {
                    continue;
                }
                continue;
            }
            let full_len = if sc.is_empty() {
                v.name.len()
            } else {
                sc.len() + 1 + v.name.len()
            };
            if best.is_none_or(|(_, blen)| full_len < blen) {
                best = Some((vi, full_len));
            }
        }
        best.map(|(vi, _)| self.var_to_meta(vi))
    }

    pub fn loaded_count(&self) -> usize {
        self.loaded.len()
    }

    pub fn load_request_count(&self) -> usize {
        self.load_requests
    }

    pub fn is_truncated(&self, idcode: u64) -> bool {
        self.loaded.get(&idcode).is_some_and(|c| c.truncated)
    }

    pub fn covered_range(&self, idcode: u64) -> Option<(u64, u64)> {
        self.loaded
            .get(&idcode)
            .map(|c| (c.covered_start, c.covered_end))
    }

    pub fn load_idcodes(&mut self, idcodes: &[u64]) -> Result<()> {
        self.load_idcodes_window(idcodes, self.min_time, self.max_time, None)
    }

    /// Ensures each signal in `idcodes` has transition data covering `[start_time, end_time]`,
    /// capping each bridge response at `max_changes` (default 50,000) and caching loaded windows
    /// so scrubbing inside a loaded window performs zero IPC calls.
    pub fn load_idcodes_window(
        &mut self,
        idcodes: &[u64],
        start_time: u64,
        end_time: u64,
        max_changes: Option<usize>,
    ) -> Result<()> {
        let req_start = start_time.clamp(self.min_time, self.max_time);
        let req_end = end_time.clamp(req_start, self.max_time);
        let cap = max_changes.unwrap_or(DEFAULT_WINDOW_MAX_CHANGES).max(1);

        let mut missing: Vec<u64> = Vec::new();
        for &id in idcodes {
            if !missing.contains(&id)
                && self
                    .loaded
                    .get(&id)
                    .is_none_or(|c| !c.covers(req_start, req_end))
            {
                missing.push(id);
            }
        }
        if missing.is_empty() {
            return Ok(());
        }

        // Pad slightly left on range queries so backward pans hit cache; scan forward up to
        // `max_time` capped by `cap` so low/medium-toggle signals finish loading in 1 call.
        let fetch_start = if req_start <= self.min_time || req_end == req_start {
            req_start
        } else {
            let span = req_end.saturating_sub(req_start);
            req_start.saturating_sub(span / 4).max(self.min_time)
        };
        let fetch_end = self.max_time;

        self.fetch_window_batch(&missing, fetch_start, fetch_end, req_start, req_end, cap)?;

        // Safety retry: if left-padding burned the transition cap before even reaching `req_start`,
        // fetch starting directly at `req_start` so the requested viewport is guaranteed covered.
        if fetch_start < req_start {
            let retry_ids: Vec<u64> = missing
                .into_iter()
                .filter(|id| {
                    self.loaded
                        .get(id)
                        .is_some_and(|c| c.truncated && c.covered_end < req_start)
                })
                .collect();
            if !retry_ids.is_empty() {
                self.fetch_window_batch(
                    &retry_ids, req_start, fetch_end, req_start, req_end, cap,
                )?;
            }
        }
        Ok(())
    }

    fn fetch_window_batch(
        &mut self,
        idcodes: &[u64],
        fetch_start: u64,
        fetch_end: u64,
        req_start: u64,
        req_end: u64,
        cap: usize,
    ) -> Result<()> {
        let req = serde_json::json!({
            "op": "load_signals",
            "idcodes": idcodes,
            "start_time": fetch_start,
            "end_time": fetch_end,
            "max_changes": cap,
        });
        self.load_requests += 1;
        let resp: FsdbLoadResponse = send_request(&mut self.stdin, &mut self.stdout, &req)?;
        if !resp.ok {
            return Err(anyhow!(
                "FSDB bridge load_signals failed: {}",
                resp.error.unwrap_or_else(|| "unknown error".to_string())
            ));
        }
        for sig in resp.signals {
            // Collapse same-timestamp delta cycles keeping final value
            let mut normalized: Vec<(u64, String)> = Vec::with_capacity(sig.changes.len());
            for (t, bits) in sig.changes {
                if let Some(last) = normalized.last_mut()
                    && last.0 == t
                {
                    last.1 = bits;
                    continue;
                }
                normalized.push((t, bits));
            }
            let cov_start = sig.covered_start.unwrap_or(self.min_time);
            let cov_end = sig.covered_end.unwrap_or(self.max_time);
            self.loaded.insert(
                sig.idcode,
                CachedFsdbSignal {
                    changes: normalized,
                    covered_start: cov_start,
                    covered_end: cov_end,
                    last_req_start: req_start,
                    last_req_end: req_end,
                    truncated: sig.truncated,
                },
            );
        }
        for &id in idcodes {
            self.loaded.entry(id).or_insert_with(|| CachedFsdbSignal {
                changes: Vec::new(),
                covered_start: fetch_start,
                covered_end: fetch_end,
                last_req_start: req_start,
                last_req_end: req_end,
                truncated: false,
            });
        }
        Ok(())
    }

    pub fn get_changes_vec(&self, idcode: u64) -> Option<&[(u64, String)]> {
        self.loaded.get(&idcode).map(|c| c.changes.as_slice())
    }
}

impl Drop for FsdbBackend {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, r#"{{"op":"close"}}"#);
        let _ = self.stdin.flush();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn send_request<T: serde::de::DeserializeOwned>(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
    req: &serde_json::Value,
) -> Result<T> {
    let line = serde_json::to_string(req)?;
    writeln!(stdin, "{line}").context("failed to write request to FSDB bridge")?;
    stdin.flush().context("failed to flush FSDB bridge stdin")?;

    // Ignore any non-protocol chatter (e.g. Synopsys libnffr license banner) on stdout
    let mut raw_line = String::new();
    loop {
        raw_line.clear();
        let n = stdout
            .read_line(&mut raw_line)
            .context("failed to read response from FSDB bridge")?;
        if n == 0 {
            return Err(anyhow!(
                "FSDB bridge exited unexpectedly before responding"
            ));
        }
        let trimmed = raw_line.trim();
        if let Some(json_part) = trimmed.strip_prefix(BRIDGE_LINE_PREFIX) {
            return serde_json::from_str::<T>(json_part).with_context(|| {
                format!("invalid JSON from FSDB bridge: {json_part}")
            });
        }
    }
}

pub fn resolve_bridge_binary(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = explicit {
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
        return Err(anyhow!(
            "configured --fsdb-bridge binary not found: {}",
            p.display()
        ));
    }

    if let Ok(env_p) = env::var("LAZY_WAVE_FSDB_BRIDGE") {
        let p = PathBuf::from(env_p);
        if p.is_file() {
            return Ok(p);
        }
    }

    // Check sibling next to current executable (and `<exe_dir>/fsdb-bridge/`)
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for cand in [
            dir.join("lazy-wave-fsdb-bridge"),
            dir.join("fsdb-bridge").join("lazy-wave-fsdb-bridge"),
        ] {
            if cand.is_file() {
                return Ok(cand);
            }
        }
    }

    // Check repo-local build output
    let local = PathBuf::from("fsdb-bridge/lazy-wave-fsdb-bridge");
    if local.is_file() {
        return Ok(local);
    }

    // Check PATH
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("lazy-wave-fsdb-bridge");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    Err(anyhow!(
        "FSDB bridge binary 'lazy-wave-fsdb-bridge' not found. Build it on a machine with Verdi/Novas via `./fsdb-bridge/build.sh` (with $VERDI_HOME or $NOVAS_HOME set), or pass `--fsdb-bridge <path>` / `LAZY_WAVE_FSDB_BRIDGE`."
    ))
}

fn build_verdi_ld_library_path() -> Option<String> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for var in ["VERDI_HOME", "NOVAS_HOME", "FSDB_READER_HOME"] {
        if let Ok(root) = env::var(var) {
            let root = PathBuf::from(root);
            for sub in [
                "share/FsdbReader/LINUX64",
                "share/FsdbReader/linux64",
                "share/PLI/VCS/LINUX64",
                "share/PLI/VCS/linux64",
                "platform/LINUX64/bin",
            ] {
                let d = root.join(sub);
                if d.is_dir() {
                    dirs.push(d);
                }
            }
        }
    }
    if dirs.is_empty() {
        return None;
    }
    let existing = env::var("LD_LIBRARY_PATH").unwrap_or_default();
    let mut joined: Vec<String> = dirs
        .into_iter()
        .map(|d| d.to_string_lossy().to_string())
        .collect();
    if !existing.is_empty() {
        joined.push(existing);
    }
    Some(joined.join(":"))
}

fn decode_compact_tree(
    scopes_c: Vec<(i32, String, usize, usize)>,
    vars_c: Vec<(u64, i32, String, i32, i32)>,
) -> (
    Vec<FsdbScopeEntry>,
    HashMap<String, usize>,
    Vec<Vec<usize>>,
    Vec<usize>,
    Vec<FsdbVarCompact>,
) {
    let mut scopes: Vec<FsdbScopeEntry> = Vec::with_capacity(scopes_c.len());
    let mut scope_path_to_idx: HashMap<String, usize> = HashMap::with_capacity(scopes_c.len());
    let mut scope_to_vars: Vec<Vec<usize>> = Vec::with_capacity(scopes_c.len());

    for (parent_idx, name, signal_count, child_scope_count) in scopes_c {
        let (full_path, depth) = if parent_idx >= 0 && (parent_idx as usize) < scopes.len() {
            let parent = &scopes[parent_idx as usize];
            (format!("{}.{name}", parent.full_path), parent.depth + 1)
        } else {
            (name.clone(), 0)
        };
        let sidx = scopes.len();
        scope_path_to_idx.insert(full_path.clone(), sidx);
        scope_to_vars.push(Vec::with_capacity(signal_count));
        scopes.push(FsdbScopeEntry {
            full_path,
            name,
            depth,
            signal_count,
            child_scope_count,
        });
    }

    let mut vars: Vec<FsdbVarCompact> = Vec::with_capacity(vars_c.len());
    let mut root_vars: Vec<usize> = Vec::new();
    for (idcode, scope_idx, name, lbit, rbit) in vars_c {
        let vi = vars.len();
        if scope_idx >= 0 && (scope_idx as usize) < scope_to_vars.len() {
            scope_to_vars[scope_idx as usize].push(vi);
        } else {
            root_vars.push(vi);
        }
        vars.push(FsdbVarCompact {
            idcode,
            scope_idx,
            name,
            lbit,
            rbit,
        });
    }

    (scopes, scope_path_to_idx, scope_to_vars, root_vars, vars)
}

fn index_legacy_tree(
    scopes: Vec<FsdbScopeEntry>,
    legacy_vars: Vec<FsdbVarEntry>,
) -> (
    Vec<FsdbScopeEntry>,
    HashMap<String, usize>,
    Vec<Vec<usize>>,
    Vec<usize>,
    Vec<FsdbVarCompact>,
) {
    let mut scope_path_to_idx: HashMap<String, usize> = HashMap::with_capacity(scopes.len());
    let mut scope_to_vars: Vec<Vec<usize>> = Vec::with_capacity(scopes.len());
    for (i, s) in scopes.iter().enumerate() {
        scope_path_to_idx.insert(s.full_path.clone(), i);
        scope_to_vars.push(Vec::with_capacity(s.signal_count));
    }

    let mut vars: Vec<FsdbVarCompact> = Vec::with_capacity(legacy_vars.len());
    let mut root_vars: Vec<usize> = Vec::new();
    for v in legacy_vars {
        let scope_idx = scope_path_to_idx
            .get(&v.scope)
            .map(|&i| i as i32)
            .unwrap_or(-1);
        let vi = vars.len();
        if scope_idx >= 0 {
            scope_to_vars[scope_idx as usize].push(vi);
        } else {
            root_vars.push(vi);
        }
        let lbit = if v.width > 1 {
            (v.width - 1) as i32
        } else {
            0
        };
        vars.push(FsdbVarCompact {
            idcode: v.idcode,
            scope_idx,
            name: v.name,
            lbit,
            rbit: 0,
        });
    }

    (scopes, scope_path_to_idx, scope_to_vars, root_vars, vars)
}

fn infer_unit_from_timescale(ts: &str) -> &'static str {
    let lower = ts.to_ascii_lowercase();
    for unit in ["zs", "as", "fs", "ps", "ns", "us", "ms"] {
        if lower.ends_with(unit) {
            return unit;
        }
    }
    if lower.ends_with('s') {
        "s"
    } else {
        "ns"
    }
}
