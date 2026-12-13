use crate::npi::NpiClient;
use crate::rtl::{RtlDriverMatch, RtlIndex};
use crate::simlog::SimLog;
use crate::wave::{Radix, ScopeInfo, SignalMeta, WaveEngine};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlBaton {
    User,
    Ai { tool: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusPanel {
    Waveform,
    Session,
    Hierarchy,
    Signals,
    Markers,
    AiCopilot,
}

impl FocusPanel {
    pub fn next(self) -> Self {
        match self {
            FocusPanel::Session => FocusPanel::Hierarchy,
            FocusPanel::Hierarchy => FocusPanel::Signals,
            FocusPanel::Signals => FocusPanel::Markers,
            FocusPanel::Markers => FocusPanel::AiCopilot,
            FocusPanel::AiCopilot => FocusPanel::Waveform,
            FocusPanel::Waveform => FocusPanel::Session,
        }
    }

    pub fn from_digit(d: char) -> Option<Self> {
        match d {
            '0' => Some(FocusPanel::Waveform),
            '1' => Some(FocusPanel::Session),
            '2' => Some(FocusPanel::Hierarchy),
            '3' => Some(FocusPanel::Signals),
            '4' => Some(FocusPanel::Markers),
            '5' => Some(FocusPanel::AiCopilot),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneExpansion {
    Normal,
    Half,
    Fullscreen,
}

impl PaneExpansion {
    pub fn expand(self) -> Self {
        match self {
            PaneExpansion::Normal => PaneExpansion::Half,
            PaneExpansion::Half => PaneExpansion::Fullscreen,
            PaneExpansion::Fullscreen => PaneExpansion::Fullscreen,
        }
    }

    pub fn shrink(self) -> Self {
        match self {
            PaneExpansion::Fullscreen => PaneExpansion::Half,
            PaneExpansion::Half => PaneExpansion::Normal,
            PaneExpansion::Normal => PaneExpansion::Normal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BottomPaneMode {
    Hidden,
    RtlSource,
    SimLog,
}

impl BottomPaneMode {
    pub fn cycle(self) -> Self {
        match self {
            BottomPaneMode::RtlSource => BottomPaneMode::SimLog,
            BottomPaneMode::SimLog => BottomPaneMode::Hidden,
            BottomPaneMode::Hidden => BottomPaneMode::RtlSource,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchedSignal {
    pub full_path: String,
    pub display_name: String,
    pub width: u32,
    pub radix: Radix,
    pub pinned_by_ai: bool,
    #[serde(default)]
    pub group: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Marker {
    pub time: u64,
    pub label: String,
    pub by_ai: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggerEntry {
    pub expr: String,
    pub matches: Vec<(u64, u64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Annotation {
    pub time: u64,
    pub signal: Option<String>,
    pub note: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HypothesisStatus {
    Testing,
    RuledOut,
    Confirmed,
}

impl HypothesisStatus {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_uppercase().replace('_', " ").as_str() {
            "CONFIRMED" => HypothesisStatus::Confirmed,
            "RULED OUT" | "RULEDOUT" | "REJECTED" => HypothesisStatus::RuledOut,
            _ => HypothesisStatus::Testing,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            HypothesisStatus::Testing => "TESTING",
            HypothesisStatus::RuledOut => "RULED OUT",
            HypothesisStatus::Confirmed => "CONFIRMED",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hypothesis {
    pub id: String,
    pub status: HypothesisStatus,
    pub summary: String,
    pub patch: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentFeedEntry {
    pub seq: usize,
    pub tool: String,
    pub summary: String,
    pub ok: bool,
}

#[derive(Debug, Clone)]
pub enum ModalState {
    None,
    SignalSearch {
        query: String,
        results: Vec<SignalMeta>,
        selected: usize,
    },
    CommandPrompt {
        input: String,
        error: Option<String>,
    },
    MarkerPrompt {
        input: String,
    },
    Help,
    Approval {
        command: String,
        args: Option<String>,
    },
}

pub struct PendingApproval {
    pub command: String,
    pub args: Option<String>,
    pub responder: oneshot::Sender<bool>,
}

pub struct AppState {
    pub wave: WaveEngine,
    pub rtl: RtlIndex,
    pub simlog: SimLog,
    pub npi: Option<NpiClient>,

    pub wave_path: PathBuf,
    pub rtl_dir: Option<PathBuf>,
    pub daidir: Option<PathBuf>,
    pub log_path: Option<PathBuf>,
    pub mcp_addr: String,
    pub rerun_cmd: Option<String>,

    // Viewport & time navigation
    pub cursor_time: u64,
    pub view_start: u64,
    pub view_end: u64,

    // Control Baton & AI co-pilot state
    pub baton: ControlBaton,
    pub follow_ai: bool,
    pub ai_goal: String,
    pub active_ai_cancel: Option<CancellationToken>,

    // Navigation & panels
    pub focus: FocusPanel,
    pub expansion: PaneExpansion,
    pub bottom_pane: BottomPaneMode,
    pub wave_compact: bool,
    pub hierarchy_tab: usize, // 0: Hierarchy, 1: Signals in Scope, 2: Log Errors
    pub signals_tab: usize,   // 0: Watchlist, 1: Changed @ T
    pub markers_tab: usize,   // 0: Markers, 1: Triggers
    pub ai_tab: usize,        // 0: Agent Feed, 1: Hypotheses, 2: MCP Log

    // Cached hierarchy browsing
    pub scopes: Vec<ScopeInfo>,
    pub expanded_scopes: HashSet<String>,
    pub selected_scope_idx: usize,
    pub scope_signals: Vec<SignalMeta>,
    pub selected_scope_sig_idx: usize,
    pub selected_log_err_idx: usize,

    // Active watchlist, markers, triggers, AI artifacts
    pub watched: Vec<WatchedSignal>,
    pub collapsed_groups: HashSet<String>,
    pub selected_signal_idx: usize,
    pub revision: u64,
    pub selected_marker_idx: usize,
    pub selected_trigger_idx: usize,
    pub selected_hypothesis_idx: usize,
    pub selected_feed_idx: usize,

    pub markers: Vec<Marker>,
    pub triggers: Vec<TriggerEntry>,
    pub annotations: Vec<Annotation>,
    pub hypotheses: Vec<Hypothesis>,
    pub agent_feed: Vec<AgentFeedEntry>,
    pub mcp_log: Vec<String>,
    pub mcp_call_count: usize,

    // RTL focus override (file, line)
    pub rtl_focus: Option<(PathBuf, usize)>,

    // Modals, approvals, status
    pub modal: ModalState,
    pub pending_approval: Option<PendingApproval>,
    pub status_message: Option<String>,
    pub should_quit: bool,
}

impl AppState {
    pub fn new(
        mut wave: WaveEngine,
        rtl: RtlIndex,
        simlog: SimLog,
        wave_path: PathBuf,
        rtl_dir: Option<PathBuf>,
        log_path: Option<PathBuf>,
        mcp_addr: String,
        rerun_cmd: Option<String>,
    ) -> Self {
        let (t_min, t_max) = wave.time_range();
        let initial_end = if t_max > t_min { t_max } else { t_min + 100 };
        let scopes = wave.all_scopes_flat();
        let mut expanded_scopes = HashSet::new();
        if let Some(first) = scopes.first() {
            expanded_scopes.insert(first.full_path.clone());
        }
        let scope_signals = scopes
            .first()
            .map(|s| wave.signals_in_scope(&s.full_path))
            .unwrap_or_default();

        // Auto-watch up to 6 initial signals from the deepest or first populated scope so UI is immediately alive
        let mut watched = Vec::new();
        let initial_candidates = wave.search_signals("", None, 8);
        for meta in initial_candidates.into_iter().take(6) {
            if wave.ensure_loaded(&meta.full_path).is_ok() {
                watched.push(WatchedSignal {
                    full_path: meta.full_path,
                    display_name: meta.display_name,
                    width: meta.width,
                    radix: Radix::Hex,
                    pinned_by_ai: false,
                    group: None,
                });
            }
        }

        let bottom_pane = if !rtl.is_empty() {
            BottomPaneMode::RtlSource
        } else if !simlog.is_empty() {
            BottomPaneMode::SimLog
        } else {
            BottomPaneMode::Hidden
        };

        Self {
            wave,
            rtl,
            simlog,
            npi: None,
            wave_path,
            rtl_dir,
            daidir: None,
            log_path,
            mcp_addr,
            rerun_cmd,
            cursor_time: t_min,
            view_start: t_min,
            view_end: initial_end,
            baton: ControlBaton::User,
            follow_ai: true,
            ai_goal: "Idle — waiting for agy MCP connection".to_string(),
            active_ai_cancel: None,
            focus: FocusPanel::Signals,
            expansion: PaneExpansion::Normal,
            bottom_pane,
            wave_compact: false,
            hierarchy_tab: 0,
            signals_tab: 0,
            markers_tab: 0,
            ai_tab: 0,
            scopes,
            expanded_scopes,
            selected_scope_idx: 0,
            scope_signals,
            selected_scope_sig_idx: 0,
            selected_log_err_idx: 0,
            watched,
            collapsed_groups: HashSet::new(),
            selected_signal_idx: 0,
            revision: 1,
            selected_marker_idx: 0,
            selected_trigger_idx: 0,
            selected_hypothesis_idx: 0,
            selected_feed_idx: 0,
            markers: Vec::new(),
            triggers: Vec::new(),
            annotations: Vec::new(),
            hypotheses: Vec::new(),
            agent_feed: Vec::new(),
            mcp_log: Vec::new(),
            mcp_call_count: 0,
            rtl_focus: None,
            modal: ModalState::None,
            pending_approval: None,
            status_message: None,
            should_quit: false,
        }
    }

    pub fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1).max(1);
    }

    pub fn selected_signal(&self) -> Option<&WatchedSignal> {
        self.watched.get(self.selected_signal_idx)
    }

    pub fn add_watched_signal(
        &mut self,
        query: &str,
        radix: Option<Radix>,
        by_ai: bool,
    ) -> anyhow::Result<WatchedSignal> {
        self.add_watched_signal_in_group(query, radix, by_ai, None)
    }

    pub fn add_watched_signal_in_group(
        &mut self,
        query: &str,
        radix: Option<Radix>,
        by_ai: bool,
        group: Option<String>,
    ) -> anyhow::Result<WatchedSignal> {
        let meta = self.wave.ensure_loaded(query)?;
        if let Some(existing) = self
            .watched
            .iter_mut()
            .find(|w| w.full_path == meta.full_path)
        {
            if let Some(r) = radix {
                existing.radix = r;
            }
            if by_ai {
                existing.pinned_by_ai = true;
            }
            if group.is_some() {
                existing.group = group;
            }
            let cloned = existing.clone();
            self.bump_revision();
            return Ok(cloned);
        }
        let ws = WatchedSignal {
            full_path: meta.full_path,
            display_name: meta.display_name,
            width: meta.width,
            radix: radix.unwrap_or(Radix::Hex),
            pinned_by_ai: by_ai,
            group,
        };
        if let Some(ref mut npi) = self.npi {
            let _ = npi.preload_type_info(&ws.full_path);
        }
        self.watched.push(ws.clone());
        if by_ai && self.follow_ai {
            self.selected_signal_idx = self.watched.len().saturating_sub(1);
        }
        self.bump_revision();
        Ok(ws)
    }

    pub fn add_signals_in_scope(
        &mut self,
        scope: &str,
        pattern: Option<&str>,
        group: Option<String>,
        limit: usize,
    ) -> usize {
        let limit = if limit == 0 { 64 } else { limit };
        let sigs = match pattern.map(str::trim).filter(|p| !p.is_empty()) {
            Some(pat) => self.wave.search_signals(pat, Some(scope), limit),
            None => self
                .wave
                .signals_in_scope(scope)
                .into_iter()
                .take(limit)
                .collect(),
        };
        let mut added = 0usize;
        for meta in sigs {
            if self
                .add_watched_signal_in_group(&meta.full_path, None, false, group.clone())
                .is_ok()
            {
                added += 1;
            }
        }
        if added > 0 {
            self.bump_revision();
        }
        added
    }

    pub fn move_watched_signal(&mut self, from: usize, to: usize) -> bool {
        if from >= self.watched.len() || to >= self.watched.len() || from == to {
            return false;
        }
        let item = self.watched.remove(from);
        self.watched.insert(to, item);
        if self.selected_signal_idx == from {
            self.selected_signal_idx = to;
        } else if from < self.selected_signal_idx && self.selected_signal_idx <= to {
            self.selected_signal_idx -= 1;
        } else if to <= self.selected_signal_idx && self.selected_signal_idx < from {
            self.selected_signal_idx += 1;
        }
        self.bump_revision();
        true
    }

    pub fn set_signal_group(&mut self, index: usize, group: Option<String>) -> bool {
        let Some(ws) = self.watched.get_mut(index) else {
            return false;
        };
        ws.group = group.map(|g| g.trim().to_string()).filter(|g| !g.is_empty());
        self.bump_revision();
        true
    }

    pub fn toggle_group_collapsed(&mut self, group: &str) -> bool {
        let collapsed = if self.collapsed_groups.contains(group) {
            self.collapsed_groups.remove(group);
            false
        } else {
            self.collapsed_groups.insert(group.to_string());
            true
        };
        self.bump_revision();
        collapsed
    }

    /// Computes minimal unique hierarchical names for all watched signals so duplicate
    /// leaf names across instances (e.g. `u_ch0.u_fifo.wr_ptr` vs `u_ch1.u_fifo.wr_ptr`)
    /// are automatically disambiguated while unique names stay concise.
    pub fn smart_display_names(&self) -> Vec<String> {
        use std::collections::HashMap;
        let mut base_counts: HashMap<&str, usize> = HashMap::new();
        for ws in &self.watched {
            *base_counts.entry(ws.display_name.as_str()).or_insert(0) += 1;
        }

        let mut labels: Vec<String> = self
            .watched
            .iter()
            .map(|w| w.display_name.clone())
            .collect();

        // For any colliding display_name group, prepend parent scope segments until unique
        let mut depth_for: Vec<usize> = vec![0; self.watched.len()];
        for _step in 0..16 {
            let mut label_counts: HashMap<String, Vec<usize>> = HashMap::new();
            for (i, lbl) in labels.iter().enumerate() {
                label_counts.entry(lbl.clone()).or_default().push(i);
            }
            let mut changed = false;
            for (_lbl, idxs) in label_counts {
                if idxs.len() <= 1 {
                    continue;
                }
                for i in idxs {
                    let ws = &self.watched[i];
                    let parts: Vec<&str> = ws.full_path.split('.').collect();
                    let parent_count = parts.len().saturating_sub(1);
                    if depth_for[i] < parent_count {
                        depth_for[i] += 1;
                        let start = parent_count - depth_for[i];
                        let prefix = parts[start..parent_count].join(".");
                        labels[i] = format!("{prefix}.{}", ws.display_name);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        labels
    }

    pub fn remove_watched_signal(&mut self, query: &str) -> bool {
        let resolved = self
            .wave
            .resolve_signal(query)
            .map(|m| m.full_path)
            .unwrap_or_else(|_| query.to_string());
        let before = self.watched.len();
        self.watched
            .retain(|w| w.full_path != resolved && w.full_path != query && w.display_name != query);
        if self.selected_signal_idx >= self.watched.len() && !self.watched.is_empty() {
            self.selected_signal_idx = self.watched.len() - 1;
        }
        let removed = self.watched.len() != before;
        if removed {
            self.bump_revision();
        }
        removed
    }

    pub fn jump_time(&mut self, time: u64, window: Option<u64>) {
        let (t_min, t_max) = self.wave.time_range();
        let clamped = time.clamp(t_min, t_max.max(t_min));
        self.cursor_time = clamped;

        let span = window
            .filter(|&w| w > 0)
            .unwrap_or_else(|| self.view_end.saturating_sub(self.view_start).max(20));

        if window.is_some() || clamped < self.view_start || clamped > self.view_end {
            let half = span / 2;
            let mut start = clamped.saturating_sub(half).max(t_min);
            let mut end = start.saturating_add(span);
            if t_max > t_min && end > t_max {
                end = t_max;
                start = end.saturating_sub(span).max(t_min);
            }
            self.view_start = start;
            self.view_end = end.max(start + 1);
        }
        self.bump_revision();
    }

    pub fn scrub_time(&mut self, delta_steps: i64) {
        let span = self.view_end.saturating_sub(self.view_start).max(10);
        let step = (span / 40).max(1);
        let new_t = if delta_steps >= 0 {
            self.cursor_time.saturating_add(step * delta_steps as u64)
        } else {
            self.cursor_time
                .saturating_sub(step * (-delta_steps) as u64)
        };
        self.jump_time(new_t, None);
    }

    pub fn zoom(&mut self, zoom_in: bool) {
        let (t_min, t_max) = self.wave.time_range();
        let total = t_max.saturating_sub(t_min).max(10);
        let cur_span = self.view_end.saturating_sub(self.view_start).max(4);
        let new_span = if zoom_in {
            (cur_span / 2).max(4)
        } else {
            cur_span.saturating_mul(2).min(total)
        };
        self.jump_time(self.cursor_time, Some(new_span));
    }

    pub fn add_marker(&mut self, time: u64, label: String, by_ai: bool) {
        if let Some(existing) = self
            .markers
            .iter_mut()
            .find(|m| m.time == time && m.by_ai == by_ai)
        {
            existing.label = label;
        } else {
            self.markers.push(Marker { time, label, by_ai });
            self.markers.sort_by_key(|m| m.time);
        }
        self.bump_revision();
    }

    pub fn add_annotation(&mut self, time: u64, signal: Option<String>, note: String) {
        let resolved_sig = signal.map(|s| {
            self.wave
                .resolve_signal(&s)
                .map(|m| m.full_path)
                .unwrap_or(s)
        });
        self.annotations.push(Annotation {
            time,
            signal: resolved_sig,
            note,
        });
        self.bump_revision();
    }

    pub fn upsert_hypothesis(
        &mut self,
        id: String,
        status: HypothesisStatus,
        summary: String,
        patch: Option<String>,
    ) {
        if let Some(existing) = self.hypotheses.iter_mut().find(|h| h.id == id) {
            existing.status = status;
            existing.summary = summary;
            if patch.is_some() {
                existing.patch = patch;
            }
        } else {
            self.hypotheses.push(Hypothesis {
                id,
                status,
                summary,
                patch,
            });
        }
        self.bump_revision();
    }

    pub fn record_agent_feed(&mut self, tool: &str, summary: String, ok: bool) {
        self.mcp_call_count += 1;
        let seq = self.mcp_call_count;
        self.agent_feed.push(AgentFeedEntry {
            seq,
            tool: tool.to_string(),
            summary,
            ok,
        });
        if self.agent_feed.len() > 200 {
            self.agent_feed.remove(0);
        }
        self.selected_feed_idx = self.agent_feed.len().saturating_sub(1);
        self.bump_revision();
    }

    pub fn record_mcp_log(&mut self, line: String) {
        self.mcp_log.push(line);
        if self.mcp_log.len() > 200 {
            self.mcp_log.remove(0);
        }
    }

    pub fn refresh_scope_signals(&mut self) {
        if let Some(scope) = self.scopes.get(self.selected_scope_idx) {
            self.scope_signals = self.wave.signals_in_scope(&scope.full_path);
            self.selected_scope_sig_idx = 0;
        }
    }

    pub fn reclaim_user_baton(&mut self) {
        if let Some(token) = self.active_ai_cancel.take() {
            token.cancel();
        }
        self.baton = ControlBaton::User;
        self.status_message = Some("Reclaimed BATON: USER".to_string());
    }

    pub fn attach_npi(&mut self, mut npi: NpiClient) {
        self.daidir = Some(npi.daidir().to_path_buf());
        for ws in &self.watched {
            let _ = npi.preload_type_info(&ws.full_path);
        }
        self.npi = Some(npi);
        if self.bottom_pane == BottomPaneMode::Hidden {
            self.bottom_pane = BottomPaneMode::RtlSource;
        }
    }

    pub fn check_npi_idle(&mut self) {
        if let Some(ref mut npi) = self.npi {
            npi.disconnect_if_idle();
        }
    }

    pub fn scope_module_name(&self, full_scope_path: &str) -> Option<&str> {
        self.npi
            .as_ref()
            .and_then(|n| n.scope_module(full_scope_path))
    }

    pub fn enum_label_for(&self, full_signal_path: &str, raw_bits: &str) -> Option<&str> {
        self.npi
            .as_ref()
            .and_then(|n| n.lookup_enum_label(full_signal_path, raw_bits))
    }

    pub fn find_rtl_drivers(&mut self, signal_query: &str) -> Vec<RtlDriverMatch> {
        let full_path = self
            .wave
            .resolve_signal(signal_query)
            .map(|m| m.full_path)
            .unwrap_or_else(|_| signal_query.to_string());
        if let Some(ref mut npi) = self.npi
            && let Ok(matches) = npi.get_drivers(&full_path)
            && !matches.is_empty()
        {
            return matches;
        }
        self.rtl.find_drivers(&full_path)
    }

    pub fn find_rtl_loads(&mut self, signal_query: &str) -> Vec<RtlDriverMatch> {
        let full_path = self
            .wave
            .resolve_signal(signal_query)
            .map(|m| m.full_path)
            .unwrap_or_else(|_| signal_query.to_string());
        if let Some(ref mut npi) = self.npi
            && let Ok(matches) = npi.get_loads(&full_path)
        {
            return matches;
        }
        Vec::new()
    }

    pub fn resolve_rtl_target_for_selected(&mut self) -> Option<(PathBuf, usize)> {
        if let Some((path, line)) = self.rtl_focus.clone() {
            self.rtl.ensure_file_loaded(&path);
            return Some((path, line));
        }
        let sig_path = self.selected_signal()?.full_path.clone();
        let drivers = self.find_rtl_drivers(&sig_path);
        let first = drivers.first()?;
        if let Some(resolved) = self.rtl.resolve_file(&first.file) {
            return Some((resolved, first.line));
        }
        let p = PathBuf::from(&first.file);
        if p.is_file() && self.rtl.ensure_file_loaded(&p) {
            return Some((p, first.line));
        }
        None
    }
}
