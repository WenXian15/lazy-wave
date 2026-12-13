use crate::fsdb::FsdbBackend;
use anyhow::{Context, Result, anyhow};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use wellen::{
    FileFormat, Hierarchy, LoadOptions, ScopeRef, Signal, SignalRef, SignalSource, SignalValueRef,
    TimeTable, TimeTableIdx, TimescaleUnit, VarRef, viewers,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Radix {
    #[default]
    Hex,
    Bin,
    Dec,
    Signed,
    Ascii,
}

impl Radix {
    pub fn next(self) -> Self {
        match self {
            Radix::Hex => Radix::Bin,
            Radix::Bin => Radix::Dec,
            Radix::Dec => Radix::Signed,
            Radix::Signed => Radix::Ascii,
            Radix::Ascii => Radix::Hex,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Radix::Hex => "hex",
            Radix::Bin => "bin",
            Radix::Dec => "dec",
            Radix::Signed => "signed",
            Radix::Ascii => "ascii",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "hex" | "h" | "x" => Some(Radix::Hex),
            "bin" | "b" => Some(Radix::Bin),
            "dec" | "d" | "u" | "unsigned" => Some(Radix::Dec),
            "signed" | "s" | "int" => Some(Radix::Signed),
            "ascii" | "str" | "a" => Some(Radix::Ascii),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScopeInfo {
    pub full_path: String,
    pub name: String,
    pub depth: usize,
    pub signal_count: usize,
    pub child_scope_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalMeta {
    pub full_path: String,
    pub name: String,
    pub display_name: String,
    pub scope: String,
    pub width: u32,
    #[serde(skip)]
    pub signal_ref: Option<SignalRef>,
    #[serde(skip)]
    pub fsdb_idcode: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValueSample {
    pub signal: String,
    pub time: u64,
    pub width: u32,
    pub raw_bits: String,
    pub formatted: String,
    pub has_x: bool,
    pub has_z: bool,
    pub changed_at_time: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangeEvent {
    pub time: u64,
    pub values: HashMap<String, String>,
    pub changed_signals: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionDir {
    Next,
    Prev,
}

impl TransitionDir {
    pub fn parse(s: Option<&str>) -> Self {
        match s.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("prev" | "previous" | "back" | "backward") => TransitionDir::Prev,
            _ => TransitionDir::Next,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransitionMatch {
    pub signal: String,
    pub time: u64,
    pub prev_value: Option<String>,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConditionMatch {
    pub start_time: u64,
    pub end_time: u64,
    pub values: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanvasSegment {
    pub start_time: u64,
    pub end_time: u64,
    pub raw_bits: String,
    pub formatted: String,
    pub has_x: bool,
    pub has_z: bool,
    pub dense: bool,
}

#[derive(Debug, Clone)]
pub struct WaveSampleSpan {
    pub start_col: usize,
    pub end_col: usize,
    pub raw_bits: String,
    pub formatted: String,
    pub has_x: bool,
    pub has_z: bool,
    pub multi_transition: bool,
}

struct WellenState {
    path: PathBuf,
    file_format: FileFormat,
    hierarchy: Hierarchy,
    source: SignalSource,
    time_table: TimeTable,
    signals: HashMap<SignalRef, Signal>,
    all_vars: Vec<(SignalMeta, VarRef, SignalRef)>,
    path_to_idx: HashMap<String, usize>,
}

enum WaveBackend {
    Wellen(WellenState),
    Fsdb(FsdbBackend),
}

pub struct WaveEngine {
    backend: WaveBackend,
}

impl WaveEngine {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        Self::open_with_bridge(path, None)
    }

    pub fn open_with_bridge<P: AsRef<Path>>(
        path: P,
        fsdb_bridge: Option<&Path>,
    ) -> Result<Self> {
        let path_ref = path.as_ref();
        let is_fsdb = path_ref
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("fsdb"));

        if is_fsdb {
            let fsdb = FsdbBackend::open(path_ref, fsdb_bridge)?;
            return Ok(Self {
                backend: WaveBackend::Fsdb(fsdb),
            });
        }

        let wellen = open_wellen_state(path_ref)?;
        Ok(Self {
            backend: WaveBackend::Wellen(wellen),
        })
    }

    pub fn reload(&mut self) -> Result<()> {
        match &mut self.backend {
            WaveBackend::Wellen(w) => {
                let fresh = open_wellen_state(&w.path)?;
                let previously_loaded: Vec<String> = w
                    .all_vars
                    .iter()
                    .filter(|(_, _, sref)| w.signals.contains_key(sref))
                    .map(|(meta, _, _)| meta.full_path.clone())
                    .collect();
                *w = fresh;
                for p in previously_loaded {
                    let _ = self.ensure_loaded(&p);
                }
                Ok(())
            }
            WaveBackend::Fsdb(f) => f.reload(),
        }
    }

    pub fn path(&self) -> &Path {
        match &self.backend {
            WaveBackend::Wellen(w) => &w.path,
            WaveBackend::Fsdb(f) => f.path(),
        }
    }

    pub fn format_name(&self) -> &'static str {
        match &self.backend {
            WaveBackend::Wellen(w) => match w.file_format {
                FileFormat::Fst => "FST",
                FileFormat::Vcd => "VCD",
                FileFormat::Ghw => "GHW",
                FileFormat::Unknown => "UNKNOWN",
            },
            WaveBackend::Fsdb(_) => "FSDB",
        }
    }

    pub fn timescale_str(&self) -> String {
        match &self.backend {
            WaveBackend::Wellen(w) => match w.hierarchy.timescale() {
                Some(ts) => {
                    let unit = match ts.unit {
                        TimescaleUnit::ZeptoSeconds => "zs",
                        TimescaleUnit::AttoSeconds => "as",
                        TimescaleUnit::FemtoSeconds => "fs",
                        TimescaleUnit::PicoSeconds => "ps",
                        TimescaleUnit::NanoSeconds => "ns",
                        TimescaleUnit::MicroSeconds => "us",
                        TimescaleUnit::MilliSeconds => "ms",
                        TimescaleUnit::Seconds => "s",
                        TimescaleUnit::Unknown => "",
                    };
                    format!("{}{}", ts.factor, unit)
                }
                None => "1ns".to_string(),
            },
            WaveBackend::Fsdb(f) => f.timescale_str().to_string(),
        }
    }

    pub fn time_unit_suffix(&self) -> &str {
        match &self.backend {
            WaveBackend::Wellen(w) => match w.hierarchy.timescale().map(|t| t.unit) {
                Some(TimescaleUnit::ZeptoSeconds) => "zs",
                Some(TimescaleUnit::AttoSeconds) => "as",
                Some(TimescaleUnit::FemtoSeconds) => "fs",
                Some(TimescaleUnit::PicoSeconds) => "ps",
                Some(TimescaleUnit::NanoSeconds) => "ns",
                Some(TimescaleUnit::MicroSeconds) => "us",
                Some(TimescaleUnit::MilliSeconds) => "ms",
                Some(TimescaleUnit::Seconds) => "s",
                _ => "ns",
            },
            WaveBackend::Fsdb(f) => f.time_unit_suffix(),
        }
    }

    pub fn format_time(&self, t: u64) -> String {
        format!("{}{}", t, self.time_unit_suffix())
    }

    pub fn time_range(&self) -> (u64, u64) {
        match &self.backend {
            WaveBackend::Wellen(w) => {
                let min = w.time_table.first().copied().unwrap_or(0);
                let max = w.time_table.last().copied().unwrap_or(0);
                (min, max)
            }
            WaveBackend::Fsdb(f) => f.time_range(),
        }
    }

    pub fn total_signal_count(&self) -> usize {
        match &self.backend {
            WaveBackend::Wellen(w) => w.all_vars.len(),
            WaveBackend::Fsdb(f) => f.var_count(),
        }
    }

    pub fn loaded_signal_count(&self) -> usize {
        match &self.backend {
            WaveBackend::Wellen(w) => w.signals.len(),
            WaveBackend::Fsdb(f) => f.loaded_count(),
        }
    }

    pub fn list_scopes(&self, scope: Option<&str>, max_depth: usize) -> Vec<ScopeInfo> {
        let max_depth = max_depth.max(1);
        match &self.backend {
            WaveBackend::Wellen(w) => {
                let mut out = Vec::new();
                if let Some(scope_path) = scope.filter(|s| !s.trim().is_empty()) {
                    let parts: Vec<&str> = scope_path.split('.').collect();
                    if let Some(sref) = w.hierarchy.lookup_scope(&parts) {
                        collect_wellen_child_scopes(&w.hierarchy, sref, 0, max_depth, &mut out);
                    }
                } else {
                    for sref in w.hierarchy.scopes() {
                        push_wellen_scope(&w.hierarchy, sref, 0, &mut out);
                        if max_depth > 1 {
                            collect_wellen_child_scopes(
                                &w.hierarchy,
                                sref,
                                1,
                                max_depth,
                                &mut out,
                            );
                        }
                    }
                }
                out
            }
            WaveBackend::Fsdb(f) => {
                let parent = scope.map(str::trim).filter(|s| !s.is_empty());
                let mut out = Vec::new();
                for s in f.scopes() {
                    if let Some(p) = parent {
                        let prefix = format!("{p}.");
                        if let Some(rest) = s.full_path.strip_prefix(&prefix) {
                            let rel_depth = rest.matches('.').count();
                            if rel_depth < max_depth {
                                out.push(ScopeInfo {
                                    full_path: s.full_path.clone(),
                                    name: s.name.clone(),
                                    depth: rel_depth,
                                    signal_count: s.signal_count,
                                    child_scope_count: s.child_scope_count,
                                });
                            }
                        }
                    } else if s.depth < max_depth {
                        out.push(ScopeInfo {
                            full_path: s.full_path.clone(),
                            name: s.name.clone(),
                            depth: s.depth,
                            signal_count: s.signal_count,
                            child_scope_count: s.child_scope_count,
                        });
                    }
                }
                out
            }
        }
    }

    pub fn all_scopes_flat(&self) -> Vec<ScopeInfo> {
        self.list_scopes(None, 32)
    }

    pub fn signals_in_scope(&self, scope_path: &str) -> Vec<SignalMeta> {
        match &self.backend {
            WaveBackend::Wellen(w) => {
                let parts: Vec<&str> = scope_path.split('.').collect();
                let Some(sref) = w.hierarchy.lookup_scope(&parts) else {
                    return Vec::new();
                };
                let scope = &w.hierarchy[sref];
                let mut out = Vec::new();
                for var_ref in scope.vars(&w.hierarchy) {
                    let full = w.hierarchy[var_ref].full_name(&w.hierarchy);
                    if let Some(&idx) = w.path_to_idx.get(&full) {
                        out.push(w.all_vars[idx].0.clone());
                    }
                }
                out
            }
            WaveBackend::Fsdb(f) => f.vars_in_scope(scope_path),
        }
    }

    pub fn search_signals(
        &self,
        pattern: &str,
        scope: Option<&str>,
        limit: usize,
    ) -> Vec<SignalMeta> {
        let limit = if limit == 0 { 50 } else { limit };
        let scope_prefix = scope
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("{s}."));
        let pat = pattern.trim();
        let regex = if pat.is_empty() {
            None
        } else {
            Regex::new(&format!("(?i){pat}")).ok()
        };
        let pat_lower = pat.to_ascii_lowercase();

        let matches_filter = |meta: &SignalMeta| -> bool {
            if let Some(ref prefix) = scope_prefix
                && !meta.full_path.starts_with(prefix)
                && meta.scope != scope.unwrap_or("")
            {
                return false;
            }
            if pat.is_empty() {
                true
            } else if let Some(ref re) = regex {
                re.is_match(&meta.full_path) || re.is_match(&meta.display_name)
            } else {
                meta.full_path.to_ascii_lowercase().contains(&pat_lower)
                    || meta.display_name.to_ascii_lowercase().contains(&pat_lower)
            }
        };

        let mut results = Vec::new();
        match &self.backend {
            WaveBackend::Wellen(w) => {
                for (meta, _, _) in &w.all_vars {
                    if matches_filter(meta) {
                        results.push(meta.clone());
                        if results.len() >= limit {
                            break;
                        }
                    }
                }
            }
            WaveBackend::Fsdb(f) => {
                return f.search_vars(pattern, scope, limit);
            }
        }
        results
    }

    fn lookup_exact(&self, path: &str) -> Option<SignalMeta> {
        match &self.backend {
            WaveBackend::Wellen(w) => w.path_to_idx.get(path).map(|&idx| w.all_vars[idx].0.clone()),
            WaveBackend::Fsdb(f) => f.lookup_exact_meta(path),
        }
    }

    pub fn resolve_signal(&self, query: &str) -> Result<SignalMeta> {
        self.resolve_signal_with_preferred(query, &[])
    }

    /// Resolves a signal query, checking exact full path first, then `preferred_paths`
    /// (typically selected signal first, then watched signals) before falling back to a
    /// global suffix/leaf search across the whole design.
    pub fn resolve_signal_with_preferred(
        &self,
        query: &str,
        preferred_paths: &[String],
    ) -> Result<SignalMeta> {
        let q = query.trim();
        let q_no_range = q.split('[').next().unwrap_or(q);
        let dot_suffix = format!(".{q_no_range}");

        // 1. Exact full path match anywhere in the waveform
        if let Some(meta) = self.lookup_exact(q).or_else(|| self.lookup_exact(q_no_range)) {
            return Ok(meta);
        }

        // 2. Prefer selected signal & watched signals in the same scope, then unwatched signals
        //    in the selected signal's scope, then remaining watched signals.
        let sel_scope = preferred_paths
            .first()
            .and_then(|p| p.split('[').next().unwrap_or(p).rsplit_once('.'))
            .map(|(sc, _)| sc);

        let matches_pref = |pref: &str| -> Option<SignalMeta> {
            let pref_trimmed = pref.trim();
            let pref_no_range = pref_trimmed.split('[').next().unwrap_or(pref_trimmed);
            let pref_leaf = pref_no_range.rsplit('.').next().unwrap_or(pref_no_range);
            if pref_trimmed == q
                || pref_no_range == q_no_range
                || pref_no_range.ends_with(&dot_suffix)
                || pref_leaf == q_no_range
            {
                self.lookup_exact(pref_trimmed)
                    .or_else(|| self.lookup_exact(pref_no_range))
            } else {
                None
            }
        };

        // 2a. Selected signal + watched signals in the selected signal's scope
        for pref in preferred_paths {
            let p_scope = pref
                .trim()
                .split('[')
                .next()
                .unwrap_or(pref)
                .rsplit_once('.')
                .map(|(sc, _)| sc);
            if sel_scope.is_none() || p_scope == sel_scope {
                if let Some(meta) = matches_pref(pref) {
                    return Ok(meta);
                }
            }
        }

        // 2b. Sibling signal in the selected signal's scope (e.g. `wide_bus == ... && wr_ptr == 9`)
        if let Some(sc) = sel_scope {
            let sibling = format!("{sc}.{q_no_range}");
            if let Some(meta) = self.lookup_exact(&sibling) {
                return Ok(meta);
            }
        }

        // 2c. Remaining watched signals in other scopes
        for pref in preferred_paths {
            if let Some(meta) = matches_pref(pref) {
                return Ok(meta);
            }
        }

        // 3. Global suffix/leaf match fallback (shortest full path wins)
        match &self.backend {
            WaveBackend::Wellen(w) => {
                let mut suffix_matches: Vec<&SignalMeta> = w
                    .all_vars
                    .iter()
                    .map(|(m, _, _)| m)
                    .filter(|m| m.full_path.ends_with(&dot_suffix) || m.name == q_no_range)
                    .collect();
                if !suffix_matches.is_empty() {
                    suffix_matches.sort_by_key(|m| m.full_path.len());
                    return Ok(suffix_matches[0].clone());
                }
            }
            WaveBackend::Fsdb(f) => {
                if let Some(meta) = f.resolve_suffix_meta(q_no_range, &dot_suffix) {
                    return Ok(meta);
                }
            }
        }
        Err(anyhow!("signal not found: '{query}'"))
    }

    pub fn fsdb_load_request_count(&self) -> usize {
        match &self.backend {
            WaveBackend::Wellen(_) => 0,
            WaveBackend::Fsdb(f) => f.load_request_count(),
        }
    }

    pub fn ensure_loaded(&mut self, query: &str) -> Result<SignalMeta> {
        let (t_min, t_max) = self.time_range();
        self.ensure_loaded_range(query, t_min, t_max)
    }

    pub fn ensure_loaded_range(
        &mut self,
        query: &str,
        start_time: u64,
        end_time: u64,
    ) -> Result<SignalMeta> {
        let meta = self.resolve_signal(query)?;
        match &mut self.backend {
            WaveBackend::Wellen(w) => {
                let sref = meta
                    .signal_ref
                    .ok_or_else(|| anyhow!("missing signal ref for {}", meta.full_path))?;
                if !w.signals.contains_key(&sref) {
                    let loaded = w.source.load_signals(&[sref], &w.hierarchy, false);
                    for sig in loaded {
                        w.signals.insert(sig.signal_ref(), sig);
                    }
                }
            }
            WaveBackend::Fsdb(f) => {
                let id = meta
                    .fsdb_idcode
                    .ok_or_else(|| anyhow!("missing fsdb idcode for {}", meta.full_path))?;
                f.load_idcodes_window(&[id], start_time, end_time, None)?;
            }
        }
        Ok(meta)
    }

    pub fn ensure_loaded_many(&mut self, queries: &[String]) -> Result<Vec<SignalMeta>> {
        self.ensure_loaded_many_preferred(queries, &[])
    }

    pub fn ensure_loaded_many_preferred(
        &mut self,
        queries: &[String],
        preferred_paths: &[String],
    ) -> Result<Vec<SignalMeta>> {
        let (t_min, t_max) = self.time_range();
        self.ensure_loaded_many_range_preferred(queries, preferred_paths, t_min, t_max)
    }

    pub fn ensure_loaded_many_range_preferred(
        &mut self,
        queries: &[String],
        preferred_paths: &[String],
        start_time: u64,
        end_time: u64,
    ) -> Result<Vec<SignalMeta>> {
        let mut metas = Vec::with_capacity(queries.len());
        for q in queries {
            metas.push(self.resolve_signal_with_preferred(q, preferred_paths)?);
        }
        match &mut self.backend {
            WaveBackend::Wellen(w) => {
                let mut to_load = Vec::new();
                for meta in &metas {
                    if let Some(sref) = meta.signal_ref
                        && !w.signals.contains_key(&sref)
                        && !to_load.contains(&sref)
                    {
                        to_load.push(sref);
                    }
                }
                if !to_load.is_empty() {
                    let loaded = w.source.load_signals(&to_load, &w.hierarchy, true);
                    for sig in loaded {
                        w.signals.insert(sig.signal_ref(), sig);
                    }
                }
            }
            WaveBackend::Fsdb(f) => {
                let ids: Vec<u64> = metas.iter().filter_map(|m| m.fsdb_idcode).collect();
                if !ids.is_empty() {
                    f.load_idcodes_window(&ids, start_time, end_time, None)?;
                }
            }
        }
        Ok(metas)
    }

    fn eval_bits_at_loaded(&self, meta: &SignalMeta, time: u64) -> (String, bool) {
        match &self.backend {
            WaveBackend::Wellen(w) => {
                let Some(sref) = meta.signal_ref else {
                    return ("x".repeat(meta.width.max(1) as usize), false);
                };
                let Some((tidx, exact_time)) = wellen_time_to_idx(&w.time_table, time) else {
                    return ("x".repeat(meta.width.max(1) as usize), false);
                };
                let Some(sig) = w.signals.get(&sref) else {
                    return ("x".repeat(meta.width.max(1) as usize), false);
                };
                match sig.get_offset(tidx) {
                    Some(offset) => {
                        let val = sig.get_value_at(&offset, offset.elements.saturating_sub(1));
                        (
                            signal_value_to_bits(val, meta.width),
                            exact_time && offset.time_match,
                        )
                    }
                    None => ("x".repeat(meta.width.max(1) as usize), false),
                }
            }
            WaveBackend::Fsdb(f) => {
                let Some(id) = meta.fsdb_idcode else {
                    return ("x".repeat(meta.width.max(1) as usize), false);
                };
                let Some(changes) = f.get_changes_vec(id) else {
                    return ("x".repeat(meta.width.max(1) as usize), false);
                };
                if changes.is_empty() {
                    return ("x".repeat(meta.width.max(1) as usize), false);
                }
                match changes.binary_search_by_key(&time, |(t, _)| *t) {
                    Ok(i) => (changes[i].1.clone(), true),
                    Err(0) => ("x".repeat(meta.width.max(1) as usize), false),
                    Err(i) => (changes[i - 1].1.clone(), false),
                }
            }
        }
    }

    fn collect_change_times_in_range(
        &self,
        meta: &SignalMeta,
        start_time: u64,
        end_time: u64,
        out: &mut BTreeSet<u64>,
    ) {
        match &self.backend {
            WaveBackend::Wellen(w) => {
                if let Some(sref) = meta.signal_ref
                    && let Some(sig) = w.signals.get(&sref)
                {
                    for &tidx in sig.time_indices() {
                        if let Some(&t) = w.time_table.get(tidx as usize) {
                            if t >= start_time && t <= end_time {
                                out.insert(t);
                            } else if t > end_time {
                                break;
                            }
                        }
                    }
                }
            }
            WaveBackend::Fsdb(f) => {
                if let Some(id) = meta.fsdb_idcode
                    && let Some(changes) = f.get_changes_vec(id)
                {
                    let lo = changes.partition_point(|(t, _)| *t < start_time);
                    for (t, _) in &changes[lo..] {
                        if *t > end_time {
                            break;
                        }
                        out.insert(*t);
                    }
                }
            }
        }
    }

    fn has_multi_transitions_in_bucket(&self, meta: &SignalMeta, t0: u64, t1: u64) -> bool {
        if t1 <= t0 {
            return false;
        }
        match &self.backend {
            WaveBackend::Wellen(w) => {
                let Some(sref) = meta.signal_ref else {
                    return false;
                };
                let Some(sig) = w.signals.get(&sref) else {
                    return false;
                };
                let Some((tidx0, _)) = wellen_time_to_idx(&w.time_table, t0) else {
                    return false;
                };
                let tidx1 = wellen_time_to_idx(&w.time_table, t1)
                    .map(|(i, _)| i)
                    .unwrap_or(tidx0);
                let t_indices = sig.time_indices();
                let lo = t_indices.partition_point(|&x| x <= tidx0);
                let hi = t_indices.partition_point(|&x| x <= tidx1);
                hi.saturating_sub(lo) > 1
            }
            WaveBackend::Fsdb(f) => {
                let Some(id) = meta.fsdb_idcode else {
                    return false;
                };
                let Some(changes) = f.get_changes_vec(id) else {
                    return false;
                };
                let lo = changes.partition_point(|(t, _)| *t <= t0);
                let hi = changes.partition_point(|(t, _)| *t <= t1);
                hi.saturating_sub(lo) > 1
            }
        }
    }

    fn all_changes_collapsed(&self, meta: &SignalMeta) -> Vec<(u64, String)> {
        match &self.backend {
            WaveBackend::Wellen(w) => {
                let mut changes: Vec<(u64, String)> = Vec::new();
                if let Some(sref) = meta.signal_ref
                    && let Some(sig) = w.signals.get(&sref)
                {
                    for (tidx, val) in sig.iter_changes() {
                        if let Some(&t) = w.time_table.get(tidx as usize) {
                            let bits = signal_value_to_bits(val, meta.width);
                            if let Some(last) = changes.last_mut()
                                && last.0 == t
                            {
                                last.1 = bits;
                                continue;
                            }
                            changes.push((t, bits));
                        }
                    }
                }
                changes
            }
            WaveBackend::Fsdb(f) => meta
                .fsdb_idcode
                .and_then(|id| f.get_changes_vec(id))
                .map(|s| s.to_vec())
                .unwrap_or_default(),
        }
    }

    pub fn get_value_at(&mut self, query: &str, time: u64, radix: Radix) -> Result<ValueSample> {
        let meta = self.ensure_loaded_range(query, time, time)?;
        let (raw_bits, changed_at_time) = self.eval_bits_at_loaded(&meta, time);
        let (formatted, has_x, has_z) = format_bits(&raw_bits, meta.width, radix);
        Ok(ValueSample {
            signal: meta.full_path,
            time,
            width: meta.width,
            raw_bits,
            formatted,
            has_x,
            has_z,
            changed_at_time,
        })
    }

    pub fn get_changes(
        &mut self,
        signals: &[String],
        start_time: u64,
        end_time: u64,
        max_events: usize,
        radix: Radix,
    ) -> Result<Vec<ChangeEvent>> {
        let max_events = if max_events == 0 { 200 } else { max_events };
        let (start_time, end_time) = if start_time <= end_time {
            (start_time, end_time)
        } else {
            (end_time, start_time)
        };
        let metas = self.ensure_loaded_many_range_preferred(signals, &[], start_time, end_time)?;

        let mut candidate_times = BTreeSet::new();
        for meta in &metas {
            self.collect_change_times_in_range(meta, start_time, end_time, &mut candidate_times);
        }

        let mut events = Vec::new();
        for t in candidate_times {
            let mut values = HashMap::new();
            let mut changed_signals = Vec::new();
            for meta in &metas {
                let (raw_bits, changed) = self.eval_bits_at_loaded(meta, t);
                let (fmt, _, _) = format_bits(&raw_bits, meta.width, radix);
                values.insert(meta.full_path.clone(), fmt);
                if changed {
                    changed_signals.push(meta.full_path.clone());
                }
            }
            if !changed_signals.is_empty() {
                events.push(ChangeEvent {
                    time: t,
                    values,
                    changed_signals,
                });
                if events.len() >= max_events {
                    break;
                }
            }
        }
        Ok(events)
    }

    pub fn find_transition(
        &mut self,
        signal_query: &str,
        from_time: u64,
        direction: TransitionDir,
        match_value: Option<&str>,
    ) -> Result<Option<TransitionMatch>> {
        let (_, t_max) = self.time_range();
        let meta = match direction {
            TransitionDir::Next => self.ensure_loaded_range(signal_query, from_time, t_max)?,
            TransitionDir::Prev => {
                self.ensure_loaded_range(signal_query, from_time.saturating_sub(1), from_time)?
            }
        };
        let changes = self.all_changes_collapsed(&meta);
        let matcher = match_value.map(|m| m.trim().to_ascii_lowercase());
        let matches_edge = |prev: Option<&str>, curr: &str| -> bool {
            matches_edge_spec(prev, curr, matcher.as_deref())
        };

        match direction {
            TransitionDir::Next => {
                for i in 0..changes.len() {
                    let (t, ref curr) = changes[i];
                    if t <= from_time {
                        continue;
                    }
                    let prev = if i > 0 {
                        Some(changes[i - 1].1.as_str())
                    } else {
                        None
                    };
                    if matches_edge(prev, curr) {
                        let (curr_fmt, _, _) = format_bits(curr, meta.width, Radix::Hex);
                        let prev_fmt = prev.map(|p| format_bits(p, meta.width, Radix::Hex).0);
                        return Ok(Some(TransitionMatch {
                            signal: meta.full_path,
                            time: t,
                            prev_value: prev_fmt,
                            value: curr_fmt,
                        }));
                    }
                }
            }
            TransitionDir::Prev => {
                for i in (0..changes.len()).rev() {
                    let (t, ref curr) = changes[i];
                    if t >= from_time {
                        continue;
                    }
                    let prev = if i > 0 {
                        Some(changes[i - 1].1.as_str())
                    } else {
                        None
                    };
                    if matches_edge(prev, curr) {
                        let (curr_fmt, _, _) = format_bits(curr, meta.width, Radix::Hex);
                        let prev_fmt = prev.map(|p| format_bits(p, meta.width, Radix::Hex).0);
                        return Ok(Some(TransitionMatch {
                            signal: meta.full_path,
                            time: t,
                            prev_value: prev_fmt,
                            value: curr_fmt,
                        }));
                    }
                }
            }
        }
        Ok(None)
    }

    pub fn find_all_transitions(
        &mut self,
        signal_query: &str,
        match_value: Option<&str>,
        max_matches: usize,
    ) -> Result<(SignalMeta, Vec<u64>)> {
        let max_matches = if max_matches == 0 { 500 } else { max_matches };
        let meta = self.ensure_loaded(signal_query)?;
        let changes = self.all_changes_collapsed(&meta);
        let matcher = match_value.map(|m| m.trim().to_ascii_lowercase());

        let mut times = Vec::new();
        for i in 0..changes.len() {
            let (t, ref curr) = changes[i];
            let prev = if i > 0 {
                Some(changes[i - 1].1.as_str())
            } else {
                None
            };
            if matches_edge_spec(prev, curr, matcher.as_deref()) {
                times.push(t);
                if times.len() >= max_matches {
                    break;
                }
            }
        }
        Ok((meta, times))
    }

    pub fn find_condition(
        &mut self,
        expr_str: &str,
        start_time: Option<u64>,
        end_time: Option<u64>,
        max_matches: usize,
    ) -> Result<Vec<ConditionMatch>> {
        self.find_condition_with_preferred(expr_str, &[], start_time, end_time, max_matches)
    }

    pub fn find_condition_with_preferred(
        &mut self,
        expr_str: &str,
        preferred_paths: &[String],
        start_time: Option<u64>,
        end_time: Option<u64>,
        max_matches: usize,
    ) -> Result<Vec<ConditionMatch>> {
        let max_matches = if max_matches == 0 { 50 } else { max_matches };
        let expr = parse_condition(expr_str)?;
        let mut sig_names = BTreeSet::new();
        expr.collect_signals(&mut sig_names);
        if sig_names.is_empty() {
            return Err(anyhow!("condition references no signals: '{expr_str}'"));
        }

        let (t_min, t_max) = self.time_range();
        let win_start = start_time.unwrap_or(t_min);
        let win_end = end_time.unwrap_or(t_max);

        let mut name_to_meta = HashMap::new();
        let queries: Vec<String> = sig_names.iter().cloned().collect();
        let metas = self.ensure_loaded_many_range_preferred(
            &queries,
            preferred_paths,
            win_start,
            win_end,
        )?;
        for (q, meta) in queries.into_iter().zip(metas.into_iter()) {
            let slice = extract_bit_slice(&q, &meta);
            name_to_meta.insert(q, (meta, slice));
        }

        let mut eval_times = BTreeSet::new();
        eval_times.insert(win_start);
        for (meta, _) in name_to_meta.values() {
            self.collect_change_times_in_range(meta, win_start, win_end, &mut eval_times);
        }

        let mut matches: Vec<ConditionMatch> = Vec::new();
        let mut active_start: Option<(u64, HashMap<String, String>)> = None;

        for t in eval_times {
            let mut raw_env: HashMap<String, String> = HashMap::new();
            let mut fmt_env: HashMap<String, String> = HashMap::new();
            for (ident, (meta, slice)) in &name_to_meta {
                let (bits, _) = self.eval_bits_at_loaded(meta, t);
                let eval_bits = match slice {
                    Some((s, e)) => slice_bits(&bits, meta.width as usize, *s, *e),
                    None => bits.clone(),
                };
                let (fmt, _, _) = format_bits(&bits, meta.width, Radix::Hex);
                raw_env.insert(ident.clone(), eval_bits);
                fmt_env.insert(meta.full_path.clone(), fmt);
            }

            let holds = expr.eval(&raw_env);
            match (holds, &active_start) {
                (true, None) => {
                    active_start = Some((t, fmt_env));
                }
                (false, Some((st, vals))) => {
                    matches.push(ConditionMatch {
                        start_time: *st,
                        end_time: t,
                        values: vals.clone(),
                    });
                    active_start = None;
                    if matches.len() >= max_matches {
                        break;
                    }
                }
                _ => {}
            }
        }

        if let Some((st, vals)) = active_start
            && matches.len() < max_matches
        {
            matches.push(ConditionMatch {
                start_time: st,
                end_time: win_end,
                values: vals,
            });
        }

        Ok(matches)
    }

    pub fn sample_row(
        &mut self,
        query: &str,
        view_start: u64,
        view_end: u64,
        cols: usize,
        radix: Radix,
    ) -> Result<Vec<WaveSampleSpan>> {
        if cols == 0 {
            return Ok(Vec::new());
        }
        let meta = self.ensure_loaded_range(query, view_start, view_end)?;
        let span_t = view_end.saturating_sub(view_start).max(1);
        let mut col_vals: Vec<(String, bool)> = Vec::with_capacity(cols);

        let denom = cols.saturating_sub(1).max(1) as u128;
        for c in 0..cols {
            let t0 = view_start + (span_t as u128 * c as u128 / denom) as u64;
            let t1 = view_start + (span_t as u128 * (c + 1).min(cols - 1) as u128 / denom) as u64;
            let multi = self.has_multi_transitions_in_bucket(&meta, t0, t1);
            let (bits, _) = self.eval_bits_at_loaded(&meta, t0);
            col_vals.push((bits, multi));
        }

        let mut spans: Vec<WaveSampleSpan> = Vec::new();
        for (c, (bits, multi)) in col_vals.into_iter().enumerate() {
            if let Some(last) = spans.last_mut()
                && last.raw_bits == bits
                && !last.multi_transition
                && !multi
            {
                last.end_col = c + 1;
                continue;
            }
            let (formatted, has_x, has_z) = format_bits(&bits, meta.width, radix);
            spans.push(WaveSampleSpan {
                start_col: c,
                end_col: c + 1,
                raw_bits: bits,
                formatted,
                has_x,
                has_z,
                multi_transition: multi,
            });
        }
        Ok(spans)
    }

    /// Returns exact timestamp-accurate segments in `[view_start, view_end]` for smooth pixel-level
    /// Canvas rendering. When a signal toggles faster than `max_segments` (e.g. zoomed far out on a
    /// high-frequency clock), adjacent sub-pixel transitions are automatically collapsed into `dense`
    /// segments so the browser always stays at 60 FPS.
    pub fn canvas_segments(
        &mut self,
        query: &str,
        view_start: u64,
        view_end: u64,
        radix: Radix,
        max_segments: usize,
    ) -> Result<Vec<CanvasSegment>> {
        let meta = self.ensure_loaded_range(query, view_start, view_end)?;
        let view_end = view_end.max(view_start + 1);
        let max_segments = max_segments.max(64);

        let mut times = BTreeSet::new();
        self.collect_change_times_in_range(&meta, view_start, view_end, &mut times);

        // If transition count is reasonable, emit exact lossless timestamp segments!
        if times.len() <= max_segments {
            let mut boundaries = Vec::with_capacity(times.len() + 2);
            boundaries.push(view_start);
            for t in times {
                if t > view_start && t < view_end {
                    boundaries.push(t);
                }
            }
            boundaries.push(view_end);

            let mut out: Vec<CanvasSegment> = Vec::with_capacity(boundaries.len());
            for w in boundaries.windows(2) {
                let st = w[0];
                let en = w[1];
                if en <= st {
                    continue;
                }
                let (bits, _) = self.eval_bits_at_loaded(&meta, st);
                if let Some(last) = out.last_mut()
                    && !last.dense
                    && last.raw_bits == bits
                {
                    last.end_time = en;
                    continue;
                }
                let (formatted, has_x, has_z) = format_bits(&bits, meta.width, radix);
                out.push(CanvasSegment {
                    start_time: st,
                    end_time: en,
                    raw_bits: bits,
                    formatted,
                    has_x,
                    has_z,
                    dense: false,
                });
            }
            return Ok(out);
        }

        // Ultra-zoomed-out fallback: bucket into `max_segments` pixel slices, marking dense regions
        let span_t = view_end.saturating_sub(view_start).max(1);
        let mut out: Vec<CanvasSegment> = Vec::with_capacity(max_segments);
        for i in 0..max_segments {
            let st = view_start + (span_t as u128 * i as u128 / max_segments as u128) as u64;
            let en = view_start + (span_t as u128 * (i + 1) as u128 / max_segments as u128) as u64;
            if en <= st {
                continue;
            }
            let dense = self.has_multi_transitions_in_bucket(&meta, st, en);
            let (bits, _) = self.eval_bits_at_loaded(&meta, st);
            if let Some(last) = out.last_mut()
                && last.dense == dense
                && (dense || last.raw_bits == bits)
            {
                last.end_time = en;
                continue;
            }
            let (formatted, has_x, has_z) = format_bits(&bits, meta.width, radix);
            out.push(CanvasSegment {
                start_time: st,
                end_time: en,
                raw_bits: bits,
                formatted,
                has_x,
                has_z,
                dense,
            });
        }
        Ok(out)
    }
}

fn open_wellen_state(path_ref: &Path) -> Result<WellenState> {
    let options = LoadOptions {
        multi_thread: true,
        remove_scopes_with_empty_name: true,
    };
    let header = viewers::read_header_from_file(path_ref, &options)
        .with_context(|| format!("failed to parse waveform header: {}", path_ref.display()))?;
    let file_format = header.file_format;
    let hierarchy = header.hierarchy;
    let body = viewers::read_body(header.body, &hierarchy, None)
        .with_context(|| format!("failed to index waveform body: {}", path_ref.display()))?;

    let mut all_vars = Vec::new();
    let mut path_to_idx = HashMap::new();

    for var_ref in hierarchy.all_vars() {
        let var = &hierarchy[var_ref];
        let full_path = var.full_name(&hierarchy);
        let name = var.name(&hierarchy).to_string();
        let width = var.length(&hierarchy).unwrap_or(1);
        let display_name = if let Some(idx) = var.index() {
            if width > 1 {
                format!("{}[{}:{}]", name, idx.msb(), idx.lsb())
            } else {
                name.clone()
            }
        } else if width > 1 {
            format!("{}[{}:0]", name, width - 1)
        } else {
            name.clone()
        };
        let scope = full_path
            .rsplit_once('.')
            .map(|(s, _)| s.to_string())
            .unwrap_or_default();
        let sig_ref = var.signal_ref();
        let idx = all_vars.len();
        path_to_idx.insert(full_path.clone(), idx);
        all_vars.push((
            SignalMeta {
                full_path,
                name,
                display_name,
                scope,
                width,
                signal_ref: Some(sig_ref),
                fsdb_idcode: None,
            },
            var_ref,
            sig_ref,
        ));
    }

    Ok(WellenState {
        path: path_ref.to_path_buf(),
        file_format,
        hierarchy,
        source: body.source,
        time_table: body.time_table,
        signals: HashMap::new(),
        all_vars,
        path_to_idx,
    })
}

fn collect_wellen_child_scopes(
    hierarchy: &Hierarchy,
    parent: ScopeRef,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<ScopeInfo>,
) {
    if depth >= max_depth {
        return;
    }
    let s = &hierarchy[parent];
    for child in s.scopes(hierarchy) {
        push_wellen_scope(hierarchy, child, depth, out);
        collect_wellen_child_scopes(hierarchy, child, depth + 1, max_depth, out);
    }
}

fn push_wellen_scope(
    hierarchy: &Hierarchy,
    sref: ScopeRef,
    depth: usize,
    out: &mut Vec<ScopeInfo>,
) {
    let s = &hierarchy[sref];
    out.push(ScopeInfo {
        full_path: s.full_name(hierarchy),
        name: s.name(hierarchy).to_string(),
        depth,
        signal_count: s.vars(hierarchy).count(),
        child_scope_count: s.scopes(hierarchy).count(),
    });
}

fn wellen_time_to_idx(time_table: &[u64], time: u64) -> Option<(TimeTableIdx, bool)> {
    if time_table.is_empty() {
        return None;
    }
    match time_table.binary_search(&time) {
        Ok(i) => Some((i as TimeTableIdx, true)),
        Err(0) => Some((0, false)),
        Err(i) => Some(((i - 1) as TimeTableIdx, false)),
    }
}

pub fn signal_value_to_bits(val: SignalValueRef<'_>, width: u32) -> String {
    let s = match val {
        SignalValueRef::BitVec(bv) => bv.bit_string(),
        SignalValueRef::Real(r) => format!("{r}"),
        SignalValueRef::String(s) => s.to_string(),
        SignalValueRef::Event => "1".to_string(),
    };
    if s.is_empty() {
        "x".repeat(width.max(1) as usize)
    } else {
        s
    }
}

pub fn format_bits(bits: &str, width: u32, radix: Radix) -> (String, bool, bool) {
    let lower = bits.to_ascii_lowercase();
    let has_x = lower.contains('x') || lower.contains('u') || lower.contains('w');
    let has_z = lower.contains('z');

    if width <= 1 && lower.len() == 1 {
        let ch = match lower.as_str() {
            "0" => "0",
            "1" => "1",
            "x" => "X",
            "z" => "Z",
            other => other,
        };
        return (ch.to_string(), has_x, has_z);
    }

    match radix {
        Radix::Bin => (format!("0b{}", lower.to_ascii_uppercase()), has_x, has_z),
        Radix::Hex => {
            let hex = bits_to_hex(&lower);
            (format!("0x{hex}"), has_x, has_z)
        }
        Radix::Dec => {
            if has_x || has_z {
                (format!("0x{}", bits_to_hex(&lower)), has_x, has_z)
            } else if let Ok(v) = u128::from_str_radix(&lower, 2) {
                (v.to_string(), false, false)
            } else {
                (format!("0x{}", bits_to_hex(&lower)), false, false)
            }
        }
        Radix::Signed => {
            if has_x || has_z {
                (format!("0x{}", bits_to_hex(&lower)), has_x, has_z)
            } else if let Ok(v) = u128::from_str_radix(&lower, 2) {
                let w = (lower.len() as u32).clamp(1, 128);
                let sign_bit = 1u128 << (w - 1);
                let signed = if w == 128 {
                    v as i128
                } else if (v & sign_bit) != 0 {
                    (v as i128) - ((1u128 << w) as i128)
                } else {
                    v as i128
                };
                (signed.to_string(), false, false)
            } else {
                (format!("0x{}", bits_to_hex(&lower)), false, false)
            }
        }
        Radix::Ascii => {
            if has_x || has_z {
                (format!("0x{}", bits_to_hex(&lower)), has_x, has_z)
            } else {
                let padded = pad_bits(&lower, 8);
                let mut out = String::new();
                for chunk in padded.as_bytes().chunks(8) {
                    let s = std::str::from_utf8(chunk).unwrap_or("00000000");
                    let byte = u8::from_str_radix(s, 2).unwrap_or(0);
                    if byte.is_ascii_graphic() || byte == b' ' {
                        out.push(byte as char);
                    } else if byte != 0 {
                        out.push('.');
                    }
                }
                if out.is_empty() {
                    ("\"\"".to_string(), false, false)
                } else {
                    (format!("\"{out}\""), false, false)
                }
            }
        }
    }
}

fn pad_bits(bits: &str, group: usize) -> String {
    let rem = bits.len() % group;
    if rem == 0 {
        bits.to_string()
    } else {
        let pad_char = match bits.chars().next() {
            Some('x') => 'x',
            Some('z') => 'z',
            _ => '0',
        };
        let mut s = String::with_capacity(bits.len() + group - rem);
        for _ in 0..(group - rem) {
            s.push(pad_char);
        }
        s.push_str(bits);
        s
    }
}

fn bits_to_hex(bits: &str) -> String {
    let padded = pad_bits(bits, 4);
    let mut out = String::with_capacity(padded.len() / 4);
    for chunk in padded.as_bytes().chunks(4) {
        let s = std::str::from_utf8(chunk).unwrap_or("xxxx");
        if s.contains('x') || s.contains('u') || s.contains('w') {
            out.push('X');
        } else if s.contains('z') {
            out.push('Z');
        } else {
            let v = u8::from_str_radix(s, 2).unwrap_or(0);
            out.push(char::from_digit(v as u32, 16).unwrap().to_ascii_uppercase());
        }
    }
    out
}

fn matches_edge_spec(prev: Option<&str>, curr: &str, matcher: Option<&str>) -> bool {
    let Some(m) = matcher else {
        return prev.is_none_or(|p| p != curr);
    };
    match m {
        "rising" | "posedge" | "rise" | "0->1" => curr == "1" && prev.is_some_and(|p| p == "0"),
        "falling" | "negedge" | "fall" | "1->0" => curr == "0" && prev.is_some_and(|p| p == "1"),
        "x" | "unknown" => curr.contains('x') || curr.contains('X'),
        "z" | "highz" => curr.contains('z') || curr.contains('Z'),
        other => compare_bits_to_literal(curr, other) == Some(std::cmp::Ordering::Equal),
    }
}

fn parse_bracket_range(s: &str) -> Option<(usize, usize)> {
    let start = s.find('[')?;
    let end = s[start + 1..].find(']')? + start + 1;
    let inner = s[start + 1..end].trim();
    if let Some((a, b)) = inner.split_once(':') {
        let hi = a.trim().parse::<usize>().ok()?;
        let lo = b.trim().parse::<usize>().ok()?;
        Some((hi, lo))
    } else {
        let idx = inner.parse::<usize>().ok()?;
        Some((idx, idx))
    }
}

/// Computes an MSB-first `(start, end)` character slice into a signal's bitstring when the
/// condition identifier specifies `[msb:lsb]` or `[bit]`.
fn extract_bit_slice(ident: &str, meta: &SignalMeta) -> Option<(usize, usize)> {
    let (q_hi, q_lo) = parse_bracket_range(ident)?;
    let width = meta.width.max(1) as usize;
    let (bus_msb, bus_lsb) =
        parse_bracket_range(&meta.display_name).unwrap_or((width.saturating_sub(1), 0));

    let (start, end) = if bus_msb >= bus_lsb {
        // Standard Verilog descending range [msb:lsb]: bit bus_msb is at char 0
        let hi = q_hi.max(q_lo);
        let lo = q_hi.min(q_lo);
        if hi > bus_msb || lo < bus_lsb {
            return None;
        }
        (bus_msb - hi, bus_msb - lo + 1)
    } else {
        // Ascending range [msb:lsb] where msb < lsb: bit bus_msb is at char 0
        let lo = q_hi.min(q_lo);
        let hi = q_hi.max(q_lo);
        if lo < bus_msb || hi > bus_lsb {
            return None;
        }
        (lo - bus_msb, hi - bus_msb + 1)
    };
    if start < end && end <= width {
        Some((start, end))
    } else {
        None
    }
}

fn slice_bits(bits: &str, width: usize, start: usize, end: usize) -> String {
    let w = width.max(1);
    let normalized = if bits.len() < w {
        let pad_ch = match bits.chars().next() {
            Some('x' | 'X') => 'x',
            Some('z' | 'Z') => 'z',
            _ => '0',
        };
        format!("{}{bits}", pad_ch.to_string().repeat(w - bits.len()))
    } else if bits.len() > w {
        bits[bits.len() - w..].to_string()
    } else {
        bits.to_string()
    };
    normalized[start.min(normalized.len())..end.min(normalized.len())].to_string()
}

fn is_x_literal(lit: &str) -> bool {
    let s = lit.trim().to_ascii_lowercase().replace('_', "");
    if matches!(s.as_str(), "x" | "'x" | "unknown") {
        return true;
    }
    if let Some(hex) = s.strip_prefix("0x") {
        return !hex.is_empty() && hex.chars().all(|c| c == 'x');
    }
    if let Some((_, rhs)) = s.split_once('\'')
        && let Some(digits) = rhs.strip_prefix('h').or_else(|| rhs.strip_prefix('b'))
    {
        return !digits.is_empty() && digits.chars().all(|c| c == 'x');
    }
    false
}

fn is_z_literal(lit: &str) -> bool {
    let s = lit.trim().to_ascii_lowercase().replace('_', "");
    if matches!(s.as_str(), "z" | "'z" | "highz") {
        return true;
    }
    if let Some(hex) = s.strip_prefix("0x") {
        return !hex.is_empty() && hex.chars().all(|c| c == 'z');
    }
    if let Some((_, rhs)) = s.split_once('\'')
        && let Some(digits) = rhs.strip_prefix('h').or_else(|| rhs.strip_prefix('b'))
    {
        return !digits.is_empty() && digits.chars().all(|c| c == 'z');
    }
    false
}

fn hex_str_to_bits(hex: &str) -> Option<String> {
    if hex.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(hex.len() * 4);
    for ch in hex.chars() {
        let nibble = ch.to_digit(16)?;
        out.push(if (nibble & 8) != 0 { '1' } else { '0' });
        out.push(if (nibble & 4) != 0 { '1' } else { '0' });
        out.push(if (nibble & 2) != 0 { '1' } else { '0' });
        out.push(if (nibble & 1) != 0 { '1' } else { '0' });
    }
    Some(out)
}

fn dec_str_to_bits(dec: &str) -> Option<String> {
    if dec.is_empty() || !dec.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if let Ok(v) = dec.parse::<u128>() {
        return Some(format!("{v:b}"));
    }
    // Arbitrary-width decimal to binary for >128-bit buses
    let mut digits: Vec<u8> = dec.bytes().map(|b| b - b'0').collect();
    let mut bits_rev = Vec::new();
    while !digits.is_empty() {
        let mut carry = 0u16;
        let mut next = Vec::with_capacity(digits.len());
        for d in digits {
            let cur = carry * 10 + d as u16;
            let q = (cur / 2) as u8;
            carry = cur % 2;
            if !next.is_empty() || q != 0 {
                next.push(q);
            }
        }
        bits_rev.push(if carry == 1 { '1' } else { '0' });
        digits = next;
    }
    if bits_rev.is_empty() {
        Some("0".to_string())
    } else {
        bits_rev.reverse();
        Some(bits_rev.into_iter().collect())
    }
}

/// Parses hex (`0x...`, `N'h...`), binary (`0b...`, `N'b...`), or decimal (`N'd...`, `123`)
/// numeric literals of arbitrary bit-width into an unsigned binary string.
fn parse_literal_to_bits(lit: &str) -> Option<String> {
    let s = lit.trim().to_ascii_lowercase().replace('_', "");
    if s.is_empty() {
        return None;
    }
    if let Some(hex) = s.strip_prefix("0x") {
        return hex_str_to_bits(hex);
    }
    if let Some(bin) = s.strip_prefix("0b") {
        if !bin.is_empty() && bin.chars().all(|c| c == '0' || c == '1') {
            return Some(bin.to_string());
        }
        return None;
    }
    if let Some((width_part, rhs)) = s.split_once('\'') {
        if !width_part.is_empty() && !width_part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        if let Some(hex) = rhs.strip_prefix('h') {
            return hex_str_to_bits(hex);
        }
        if let Some(bin) = rhs.strip_prefix('b') {
            if !bin.is_empty() && bin.chars().all(|c| c == '0' || c == '1') {
                return Some(bin.to_string());
            }
            return None;
        }
        if let Some(dec) = rhs.strip_prefix('d') {
            return dec_str_to_bits(dec);
        }
        return None;
    }
    dec_str_to_bits(&s)
}

fn compare_unsigned_bitstrings(a: &str, b: &str) -> std::cmp::Ordering {
    let a_trim = a.trim_start_matches('0');
    let b_trim = b.trim_start_matches('0');
    a_trim.len().cmp(&b_trim.len()).then_with(|| a_trim.cmp(b_trim))
}

/// Returns true if `word` is a numeric or 4-state X/Z literal suitable for value search.
pub fn is_condition_literal(word: &str) -> bool {
    parse_literal_to_bits(word).is_some() || is_x_literal(word) || is_z_literal(word)
}

fn compare_bits_to_literal(bits: &str, literal: &str) -> Option<std::cmp::Ordering> {
    let b_lower = bits.to_ascii_lowercase();

    if is_x_literal(literal) {
        return Some(if b_lower.contains('x') {
            std::cmp::Ordering::Equal
        } else {
            std::cmp::Ordering::Less
        });
    }
    if is_z_literal(literal) {
        return Some(if b_lower.contains('z') {
            std::cmp::Ordering::Equal
        } else {
            std::cmp::Ordering::Less
        });
    }

    if b_lower.contains('x') || b_lower.contains('z') {
        return None;
    }
    if !b_lower.chars().all(|c| c == '0' || c == '1') {
        return None;
    }
    let rhs_bits = parse_literal_to_bits(literal)?;
    Some(compare_unsigned_bitstrings(&b_lower, &rhs_bits))
}

// --- Condition expression parser & evaluator ---

#[derive(Debug, Clone)]
enum CondExpr {
    Or(Box<CondExpr>, Box<CondExpr>),
    And(Box<CondExpr>, Box<CondExpr>),
    Not(Box<CondExpr>),
    Compare {
        lhs: Operand,
        op: CmpOp,
        rhs: Operand,
    },
    Truthy(String),
}

#[derive(Debug, Clone)]
enum Operand {
    Signal(String),
    Literal(String),
}

#[derive(Debug, Clone, Copy)]
enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CondExpr {
    fn collect_signals(&self, out: &mut BTreeSet<String>) {
        match self {
            CondExpr::Or(a, b) | CondExpr::And(a, b) => {
                a.collect_signals(out);
                b.collect_signals(out);
            }
            CondExpr::Not(a) => a.collect_signals(out),
            CondExpr::Compare { lhs, rhs, .. } => {
                if let Operand::Signal(s) = lhs {
                    out.insert(s.clone());
                }
                if let Operand::Signal(s) = rhs {
                    out.insert(s.clone());
                }
            }
            CondExpr::Truthy(s) => {
                out.insert(s.clone());
            }
        }
    }

    fn eval(&self, env: &HashMap<String, String>) -> bool {
        match self {
            CondExpr::Or(a, b) => a.eval(env) || b.eval(env),
            CondExpr::And(a, b) => a.eval(env) && b.eval(env),
            CondExpr::Not(a) => !a.eval(env),
            CondExpr::Truthy(sig) => {
                let Some(bits) = env.get(sig) else {
                    return false;
                };
                let b_lower = bits.to_ascii_lowercase();
                if b_lower.contains('x') || b_lower.contains('z') {
                    return false;
                }
                b_lower.contains('1')
            }
            CondExpr::Compare { lhs, op, rhs } => eval_compare(lhs, *op, rhs, env),
        }
    }
}

fn eval_compare(lhs: &Operand, op: CmpOp, rhs: &Operand, env: &HashMap<String, String>) -> bool {
    let ord = match (lhs, rhs) {
        (Operand::Signal(s), Operand::Literal(l)) => {
            env.get(s).and_then(|bits| compare_bits_to_literal(bits, l))
        }
        (Operand::Literal(l), Operand::Signal(s)) => env
            .get(s)
            .and_then(|bits| compare_bits_to_literal(bits, l))
            .map(|o| o.reverse()),
        (Operand::Signal(s1), Operand::Signal(s2)) => {
            let (Some(b1), Some(b2)) = (env.get(s1), env.get(s2)) else {
                return false;
            };
            let b1l = b1.to_ascii_lowercase();
            let b2l = b2.to_ascii_lowercase();
            if b1l.contains('x') || b1l.contains('z') || b2l.contains('x') || b2l.contains('z') {
                return false;
            }
            if b1l.chars().all(|c| c == '0' || c == '1')
                && b2l.chars().all(|c| c == '0' || c == '1')
            {
                Some(compare_unsigned_bitstrings(&b1l, &b2l))
            } else {
                None
            }
        }
        (Operand::Literal(l1), Operand::Literal(l2)) => {
            match (parse_literal_to_bits(l1), parse_literal_to_bits(l2)) {
                (Some(v1), Some(v2)) => Some(compare_unsigned_bitstrings(&v1, &v2)),
                _ => None,
            }
        }
    };
    match (op, ord) {
        (CmpOp::Eq, Some(std::cmp::Ordering::Equal)) => true,
        (CmpOp::Ne, Some(o)) => o != std::cmp::Ordering::Equal,
        (CmpOp::Lt, Some(std::cmp::Ordering::Less)) => true,
        (CmpOp::Le, Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)) => true,
        (CmpOp::Gt, Some(std::cmp::Ordering::Greater)) => true,
        (CmpOp::Ge, Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)) => true,
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Or,
    And,
    Not,
    LParen,
    RParen,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Word(String),
}

fn tokenize(input: &str) -> Result<Vec<Token>> {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut tokens = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            '|' if i + 1 < chars.len() && chars[i + 1] == '|' => {
                tokens.push(Token::Or);
                i += 2;
            }
            '|' => {
                tokens.push(Token::Or);
                i += 1;
            }
            '&' if i + 1 < chars.len() && chars[i + 1] == '&' => {
                tokens.push(Token::And);
                i += 2;
            }
            '&' => {
                tokens.push(Token::And);
                i += 1;
            }
            '!' if i + 2 < chars.len() && chars[i + 1] == '=' && chars[i + 2] == '=' => {
                tokens.push(Token::Ne);
                i += 3;
            }
            '!' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                tokens.push(Token::Ne);
                i += 2;
            }
            '!' => {
                tokens.push(Token::Not);
                i += 1;
            }
            '=' if i + 2 < chars.len() && chars[i + 1] == '=' && chars[i + 2] == '=' => {
                tokens.push(Token::Eq);
                i += 3;
            }
            '=' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                tokens.push(Token::Eq);
                i += 2;
            }
            '=' => {
                tokens.push(Token::Eq);
                i += 1;
            }
            '<' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                tokens.push(Token::Le);
                i += 2;
            }
            '<' => {
                tokens.push(Token::Lt);
                i += 1;
            }
            '>' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                tokens.push(Token::Ge);
                i += 2;
            }
            '>' => {
                tokens.push(Token::Gt);
                i += 1;
            }
            _ => {
                let start = i;
                while i < chars.len()
                    && !chars[i].is_whitespace()
                    && !matches!(chars[i], '(' | ')' | '|' | '&' | '!' | '=' | '<' | '>')
                {
                    i += 1;
                }
                if i == start {
                    return Err(anyhow!("unexpected character '{}' in condition", chars[i]));
                }
                let word: String = chars[start..i].iter().collect();
                match word.to_ascii_lowercase().as_str() {
                    "and" => tokens.push(Token::And),
                    "or" => tokens.push(Token::Or),
                    "not" => tokens.push(Token::Not),
                    _ => tokens.push(Token::Word(word)),
                }
            }
        }
    }
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        let t = self.tokens.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn parse_or(&mut self) -> Result<CondExpr> {
        let mut lhs = self.parse_and()?;
        while matches!(self.peek(), Some(Token::Or)) {
            self.next();
            let rhs = self.parse_and()?;
            lhs = CondExpr::Or(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<CondExpr> {
        let mut lhs = self.parse_unary()?;
        while matches!(self.peek(), Some(Token::And)) {
            self.next();
            let rhs = self.parse_unary()?;
            lhs = CondExpr::And(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<CondExpr> {
        if matches!(self.peek(), Some(Token::Not)) {
            self.next();
            return Ok(CondExpr::Not(Box::new(self.parse_unary()?)));
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<CondExpr> {
        if matches!(self.peek(), Some(Token::LParen)) {
            self.next();
            let inner = self.parse_or()?;
            if !matches!(self.next(), Some(Token::RParen)) {
                return Err(anyhow!("unclosed '(' in condition"));
            }
            return Ok(inner);
        }
        let Some(Token::Word(lhs_word)) = self.next() else {
            return Err(anyhow!("expected signal or literal in condition"));
        };
        let op = match self.peek() {
            Some(Token::Eq) => Some(CmpOp::Eq),
            Some(Token::Ne) => Some(CmpOp::Ne),
            Some(Token::Lt) => Some(CmpOp::Lt),
            Some(Token::Le) => Some(CmpOp::Le),
            Some(Token::Gt) => Some(CmpOp::Gt),
            Some(Token::Ge) => Some(CmpOp::Ge),
            _ => None,
        };
        if let Some(op) = op {
            self.next();
            let Some(Token::Word(rhs_word)) = self.next() else {
                return Err(anyhow!("expected right-hand operand in comparison"));
            };
            Ok(CondExpr::Compare {
                lhs: classify_operand(lhs_word),
                op,
                rhs: classify_operand(rhs_word),
            })
        } else {
            Ok(CondExpr::Truthy(lhs_word))
        }
    }
}

fn classify_operand(word: String) -> Operand {
    if is_condition_literal(&word) {
        Operand::Literal(word)
    } else {
        Operand::Signal(word)
    }
}

fn parse_condition(input: &str) -> Result<CondExpr> {
    let tokens = tokenize(input)?;
    if tokens.is_empty() {
        return Err(anyhow!("empty condition expression"));
    }
    let mut parser = Parser { tokens, pos: 0 };
    let expr = parser.parse_or()?;
    if parser.pos < parser.tokens.len() {
        return Err(anyhow!("unexpected trailing tokens in condition: '{input}'"));
    }
    Ok(expr)
}

/// Parses user timestamp strings like "1420", "1420ns", "1.42us", "1420000ps".
pub fn parse_timestamp_str(input: &str, default_unit: &str) -> Option<u64> {
    let s = input.trim().to_ascii_lowercase().replace('_', "");
    if s.is_empty() {
        return None;
    }
    let split_idx = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let num_str = &s[..split_idx];
    let unit_str = s[split_idx..].trim();
    let val: f64 = num_str.parse().ok()?;
    let target_exp = unit_to_exp(default_unit)?;
    let src_exp = if unit_str.is_empty() {
        target_exp
    } else {
        unit_to_exp(unit_str)?
    };
    let scale = 10f64.powi(src_exp - target_exp);
    Some((val * scale).round().max(0.0) as u64)
}

fn unit_to_exp(unit: &str) -> Option<i32> {
    match unit {
        "zs" => Some(-21),
        "as" => Some(-18),
        "fs" => Some(-15),
        "ps" => Some(-12),
        "ns" => Some(-9),
        "us" => Some(-6),
        "ms" => Some(-3),
        "s" => Some(0),
        _ => None,
    }
}
