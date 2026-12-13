use crate::state::{AppState, ControlBaton, HypothesisStatus, ModalState, PendingApproval};
use crate::wave::{Radix, TransitionDir};
use axum::Router;
use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{Implementation, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::{RwLock, oneshot};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct LazyWaveMcp {
    state: Arc<RwLock<AppState>>,
    tool_router: ToolRouter<Self>,
}

// --- Tool parameter schemas ---

#[derive(Debug, Deserialize, schemars::JsonSchema, Default)]
pub struct ListScopesParams {
    #[schemars(description = "Optional hierarchical scope path (e.g. tb.u_dut). Defaults to top-level.")]
    pub scope: Option<String>,
    #[schemars(description = "Maximum traversal depth beneath scope (default 2).")]
    pub max_depth: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SearchSignalsParams {
    #[schemars(description = "Regex or substring pattern to match signal paths.")]
    pub pattern: String,
    #[schemars(description = "Optional scope prefix filter.")]
    pub scope: Option<String>,
    #[schemars(description = "Maximum matches to return (default 50).")]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AddSignalParams {
    #[schemars(description = "Full or unique short signal path to load and pin.")]
    pub signal: String,
    #[schemars(description = "Optional display radix: hex, bin, dec, signed, or ascii.")]
    pub radix: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RemoveSignalParams {
    #[schemars(description = "Signal path or name to remove from watchlist.")]
    pub signal: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetValuesParams {
    #[schemars(description = "List of signal paths to evaluate.")]
    pub signals: Vec<String>,
    #[schemars(description = "Optional simulation timestamp (defaults to current cursor T).")]
    pub time: Option<u64>,
    #[schemars(description = "Optional radix: hex, bin, dec, signed, or ascii.")]
    pub radix: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetChangesParams {
    #[schemars(description = "List of signal paths to monitor.")]
    pub signals: Vec<String>,
    #[schemars(description = "Start timestamp of window (inclusive).")]
    pub start_time: u64,
    #[schemars(description = "End timestamp of window (inclusive).")]
    pub end_time: u64,
    #[schemars(description = "Maximum change events to return (default 100).")]
    pub max_events: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FindTransitionParams {
    #[schemars(description = "Signal path to scan for transitions.")]
    pub signal: String,
    #[schemars(description = "Starting timestamp (defaults to current cursor T).")]
    pub from_time: Option<u64>,
    #[schemars(description = "Direction: 'next' or 'prev' (default 'next').")]
    pub direction: Option<String>,
    #[schemars(description = "Optional match condition: 'rising', 'falling', 'x', 'z', or exact literal (e.g. '1', '0xA5', \"4'h8\").")]
    pub match_value: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FindConditionParams {
    #[schemars(description = "Boolean/comparison expression over signals, e.g. 'awvalid == 1 && awready == 0'.")]
    pub expr: String,
    #[schemars(description = "Optional start timestamp.")]
    pub start_time: Option<u64>,
    #[schemars(description = "Optional end timestamp.")]
    pub end_time: Option<u64>,
    #[schemars(description = "Maximum matching intervals to return (default 50).")]
    pub max_matches: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct JumpTimeParams {
    #[schemars(description = "Target simulation timestamp.")]
    pub time: u64,
    #[schemars(description = "Optional viewport time window width around target timestamp.")]
    pub window: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SetMarkerParams {
    #[schemars(description = "Timestamp where the AI marker should be placed.")]
    pub time: u64,
    #[schemars(description = "Concise label for the marker.")]
    pub label: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SearchLogParams {
    #[schemars(description = "Regex or substring pattern to search in the simulation log.")]
    pub pattern: String,
    #[schemars(description = "Maximum matching log lines (default 50).")]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetRtlParams {
    #[schemars(description = "RTL filename or relative path inside --rtl-dir.")]
    pub file: String,
    #[schemars(description = "1-based center line number.")]
    pub line: usize,
    #[schemars(description = "Number of context lines above and below (default 10).")]
    pub radius: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FindRtlDriversParams {
    #[schemars(description = "Signal path or base name to trace drivers/declarations for via Verdi NPI (--daidir) or --rtl-dir.")]
    pub signal: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FindRtlLoadsParams {
    #[schemars(description = "Signal path to trace fan-out loads for via Verdi NPI (--daidir).")]
    pub signal: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct AnnotateTimeParams {
    #[schemars(description = "Timestamp to annotate.")]
    pub time: u64,
    #[schemars(description = "Optional signal path to attach the ghost annotation under.")]
    pub signal: Option<String>,
    #[schemars(description = "Concise annotation text displayed inline in the waveform pane.")]
    pub note: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct LogHypothesisParams {
    #[schemars(description = "Short unique identifier for the hypothesis (e.g. 'H1').")]
    pub id: String,
    #[schemars(description = "Status: 'TESTING', 'RULED OUT', or 'CONFIRMED'.")]
    pub status: String,
    #[schemars(description = "Root-cause theory summary.")]
    pub summary: String,
    #[schemars(description = "Optional unified diff patch fixing the RTL issue.")]
    pub patch: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema, Default)]
pub struct SimRerunParams {
    #[schemars(description = "Optional extra CLI arguments passed to --rerun-cmd.")]
    pub args: Option<String>,
}

impl LazyWaveMcp {
    pub fn new(state: Arc<RwLock<AppState>>) -> Self {
        Self {
            state,
            tool_router: Self::tool_router(),
        }
    }

    async fn begin_ai_tool(&self, tool_name: &str, detail: &str) -> CancellationToken {
        let token = CancellationToken::new();
        let mut st = self.state.write().await;
        st.baton = ControlBaton::Ai {
            tool: tool_name.to_string(),
        };
        st.active_ai_cancel = Some(token.clone());
        st.ai_goal = format!("Running {tool_name}({detail})");
        st.record_mcp_log(format!("--> {tool_name} {detail}"));
        token
    }

    async fn finish_ai_tool(&self, tool_name: &str, summary: String, ok: bool) {
        let mut st = self.state.write().await;
        st.record_agent_feed(tool_name, summary.clone(), ok);
        st.record_mcp_log(format!("<-- {tool_name}: {summary}"));
        st.active_ai_cancel = None;
        st.baton = ControlBaton::User;
    }

    fn json_ok(val: Value) -> Result<String, McpError> {
        serde_json::to_string_pretty(&val)
            .map_err(|e| McpError::internal_error(e.to_string(), None))
    }
}

#[tool_router]
impl LazyWaveMcp {
    #[tool(
        name = "wave_get_context",
        description = "Returns waveform metadata, timescale, time range, current cursor T, watched signal values + changed flags at T, active markers, and nearby simulation log errors in one round-trip."
    )]
    async fn wave_get_context(&self) -> Result<String, McpError> {
        let _ct = self.begin_ai_tool("wave_get_context", "").await;
        let payload = {
            let mut st = self.state.write().await;
            let (t_min, t_max) = st.wave.time_range();
            let cursor_t = st.cursor_time;
            let watched_meta = st.watched.clone();
            let mut watched_vals = Vec::with_capacity(watched_meta.len());
            for ws in watched_meta {
                if let Ok(sample) = st.wave.get_value_at(&ws.full_path, cursor_t, ws.radix) {
                    let enum_label = st
                        .enum_label_for(&ws.full_path, &sample.raw_bits)
                        .map(|s| s.to_string());
                    let type_name = st
                        .npi
                        .as_ref()
                        .and_then(|n| n.type_name(&ws.full_path))
                        .map(|s| s.to_string());
                    watched_vals.push(json!({
                        "signal": ws.full_path,
                        "width": ws.width,
                        "radix": ws.radix.as_str(),
                        "value": sample.formatted,
                        "enum_label": enum_label,
                        "type_name": type_name,
                        "raw_bits": sample.raw_bits,
                        "has_x": sample.has_x,
                        "has_z": sample.has_z,
                        "changed_at_cursor": sample.changed_at_time,
                        "pinned_by_ai": ws.pinned_by_ai,
                    }));
                }
            }
            let nearby_errors = st.simlog.nearby_errors(cursor_t, 5);
            let npi_status = st.npi.as_ref().map(|n| n.status().label());
            json!({
                "file": st.wave_path.display().to_string(),
                "format": st.wave.format_name(),
                "timescale": st.wave.timescale_str(),
                "time_unit": st.wave.time_unit_suffix(),
                "time_range": { "min": t_min, "max": t_max },
                "cursor_time": cursor_t,
                "viewport": { "start": st.view_start, "end": st.view_end },
                "follow_ai": st.follow_ai,
                "daidir": st.daidir.as_ref().map(|d| d.display().to_string()),
                "npi_status": npi_status,
                "total_signals": st.wave.total_signal_count(),
                "watched_signals": watched_vals,
                "markers": st.markers,
                "nearby_log_errors": nearby_errors,
            })
        };
        self.finish_ai_tool("wave_get_context", "returned session snapshot".into(), true)
            .await;
        Self::json_ok(payload)
    }

    #[tool(
        name = "wave_list_scopes",
        description = "Lists child hierarchy scopes and signal counts beneath the given scope (defaults to top-level)."
    )]
    async fn wave_list_scopes(
        &self,
        Parameters(p): Parameters<ListScopesParams>,
    ) -> Result<String, McpError> {
        let _ct = self
            .begin_ai_tool("wave_list_scopes", p.scope.as_deref().unwrap_or("<root>"))
            .await;
        let scopes = {
            let st = self.state.read().await;
            st.wave
                .list_scopes(p.scope.as_deref(), p.max_depth.unwrap_or(2))
        };
        let count = scopes.len();
        self.finish_ai_tool("wave_list_scopes", format!("{count} scope(s)"), true)
            .await;
        Self::json_ok(json!({ "scopes": scopes }))
    }

    #[tool(
        name = "wave_search_signals",
        description = "Regex/substring search for signal paths across the design hierarchy."
    )]
    async fn wave_search_signals(
        &self,
        Parameters(p): Parameters<SearchSignalsParams>,
    ) -> Result<String, McpError> {
        let _ct = self.begin_ai_tool("wave_search_signals", &p.pattern).await;
        let matches = {
            let st = self.state.read().await;
            st.wave
                .search_signals(&p.pattern, p.scope.as_deref(), p.limit.unwrap_or(50))
        };
        let count = matches.len();
        self.finish_ai_tool("wave_search_signals", format!("{count} match(es)"), true)
            .await;
        Self::json_ok(json!({ "matches": matches }))
    }

    #[tool(
        name = "wave_add_signal",
        description = "Lazy-loads a signal via wellen and pins it in the TUI watchlist & waveform tagged [AI]."
    )]
    async fn wave_add_signal(
        &self,
        Parameters(p): Parameters<AddSignalParams>,
    ) -> Result<String, McpError> {
        let _ct = self.begin_ai_tool("wave_add_signal", &p.signal).await;
        let radix = p.radix.as_deref().and_then(Radix::parse);
        let res = {
            let mut st = self.state.write().await;
            st.add_watched_signal(&p.signal, radix, true)
        };
        match res {
            Ok(ws) => {
                self.finish_ai_tool("wave_add_signal", format!("pinned {}", ws.full_path), true)
                    .await;
                Self::json_ok(json!({ "pinned": ws }))
            }
            Err(e) => {
                self.finish_ai_tool("wave_add_signal", e.to_string(), false)
                    .await;
                Err(McpError::invalid_params(e.to_string(), None))
            }
        }
    }

    #[tool(
        name = "wave_remove_signal",
        description = "Removes a signal from the TUI watchlist."
    )]
    async fn wave_remove_signal(
        &self,
        Parameters(p): Parameters<RemoveSignalParams>,
    ) -> Result<String, McpError> {
        let _ct = self.begin_ai_tool("wave_remove_signal", &p.signal).await;
        let removed = {
            let mut st = self.state.write().await;
            st.remove_watched_signal(&p.signal)
        };
        self.finish_ai_tool(
            "wave_remove_signal",
            format!("removed={removed} ({})", p.signal),
            true,
        )
        .await;
        Self::json_ok(json!({ "signal": p.signal, "removed": removed }))
    }

    #[tool(
        name = "wave_get_values",
        description = "Evaluates 4-state (0/1/X/Z) values for the given signals at a timestamp (defaults to cursor T)."
    )]
    async fn wave_get_values(
        &self,
        Parameters(p): Parameters<GetValuesParams>,
    ) -> Result<String, McpError> {
        let _ct = self
            .begin_ai_tool("wave_get_values", &format!("{} sigs", p.signals.len()))
            .await;
        let radix = p
            .radix
            .as_deref()
            .and_then(Radix::parse)
            .unwrap_or(Radix::Hex);
        let res = {
            let mut st = self.state.write().await;
            let t = p.time.unwrap_or(st.cursor_time);
            let mut samples = Vec::new();
            let mut errors = Vec::new();
            for s in &p.signals {
                match st.wave.get_value_at(s, t, radix) {
                    Ok(v) => samples.push(v),
                    Err(e) => errors.push(format!("{s}: {e}")),
                }
            }
            (t, samples, errors)
        };
        let (t, samples, errors) = res;
        self.finish_ai_tool(
            "wave_get_values",
            format!("{} values @ {t}", samples.len()),
            errors.is_empty(),
        )
        .await;
        Self::json_ok(json!({
            "time": t,
            "values": samples,
            "errors": errors,
        }))
    }

    #[tool(
        name = "wave_get_changes",
        description = "Returns an event-compressed timeline listing only timestamps in [start_time, end_time] where any of the listed signals changed."
    )]
    async fn wave_get_changes(
        &self,
        Parameters(p): Parameters<GetChangesParams>,
    ) -> Result<String, McpError> {
        let _ct = self
            .begin_ai_tool(
                "wave_get_changes",
                &format!("{}..{}", p.start_time, p.end_time),
            )
            .await;
        let res = {
            let mut st = self.state.write().await;
            st.wave.get_changes(
                &p.signals,
                p.start_time,
                p.end_time,
                p.max_events.unwrap_or(100),
                Radix::Hex,
            )
        };
        match res {
            Ok(events) => {
                let count = events.len();
                self.finish_ai_tool("wave_get_changes", format!("{count} change event(s)"), true)
                    .await;
                Self::json_ok(json!({ "events": events, "count": count }))
            }
            Err(e) => {
                self.finish_ai_tool("wave_get_changes", e.to_string(), false)
                    .await;
                Err(McpError::invalid_params(e.to_string(), None))
            }
        }
    }

    #[tool(
        name = "wave_find_transition",
        description = "Finds the next or previous transition, rising/falling edge, exact value, or X/Z state of a signal."
    )]
    async fn wave_find_transition(
        &self,
        Parameters(p): Parameters<FindTransitionParams>,
    ) -> Result<String, McpError> {
        let _ct = self.begin_ai_tool("wave_find_transition", &p.signal).await;
        let dir = TransitionDir::parse(p.direction.as_deref());
        let res = {
            let mut st = self.state.write().await;
            let from = p.from_time.unwrap_or(st.cursor_time);
            st.wave
                .find_transition(&p.signal, from, dir, p.match_value.as_deref())
        };
        match res {
            Ok(found) => {
                let msg = match &found {
                    Some(m) => format!("found @ {} -> {}", m.time, m.value),
                    None => "no matching transition".to_string(),
                };
                self.finish_ai_tool("wave_find_transition", msg, true).await;
                Self::json_ok(json!({ "match": found }))
            }
            Err(e) => {
                self.finish_ai_tool("wave_find_transition", e.to_string(), false)
                    .await;
                Err(McpError::invalid_params(e.to_string(), None))
            }
        }
    }

    #[tool(
        name = "wave_find_condition",
        description = "Evaluates a boolean/comparison expression across signals (e.g. 'awvalid == 1 && awready == 0') and returns matching timestamp intervals."
    )]
    async fn wave_find_condition(
        &self,
        Parameters(p): Parameters<FindConditionParams>,
    ) -> Result<String, McpError> {
        let _ct = self.begin_ai_tool("wave_find_condition", &p.expr).await;
        let res = {
            let mut st = self.state.write().await;
            let preferred: Vec<String> = st.watched.iter().map(|w| w.full_path.clone()).collect();
            st.wave.find_condition_with_preferred(
                &p.expr,
                &preferred,
                p.start_time,
                p.end_time,
                p.max_matches.unwrap_or(50),
            )
        };
        match res {
            Ok(matches) => {
                let count = matches.len();
                {
                    let mut st = self.state.write().await;
                    let intervals = matches.iter().map(|m| (m.start_time, m.end_time)).collect();
                    st.triggers.push(crate::state::TriggerEntry {
                        expr: p.expr.clone(),
                        matches: intervals,
                    });
                }
                self.finish_ai_tool("wave_find_condition", format!("{count} interval(s)"), true)
                    .await;
                Self::json_ok(json!({ "expr": p.expr, "matches": matches, "count": count }))
            }
            Err(e) => {
                self.finish_ai_tool("wave_find_condition", e.to_string(), false)
                    .await;
                Err(McpError::invalid_params(e.to_string(), None))
            }
        }
    }

    #[tool(
        name = "wave_jump_time",
        description = "Moves cursor T (and optional viewport window), updating the TUI live when Follow-AI is ON."
    )]
    async fn wave_jump_time(
        &self,
        Parameters(p): Parameters<JumpTimeParams>,
    ) -> Result<String, McpError> {
        let _ct = self
            .begin_ai_tool("wave_jump_time", &format!("T={}", p.time))
            .await;
        let (applied, cursor_t, view_start, view_end) = {
            let mut st = self.state.write().await;
            if st.follow_ai {
                st.jump_time(p.time, p.window);
                (true, st.cursor_time, st.view_start, st.view_end)
            } else {
                (false, st.cursor_time, st.view_start, st.view_end)
            }
        };
        self.finish_ai_tool(
            "wave_jump_time",
            format!("T={cursor_t} (follow_applied={applied})"),
            true,
        )
        .await;
        Self::json_ok(json!({
            "applied": applied,
            "cursor_time": cursor_t,
            "viewport": { "start": view_start, "end": view_end },
        }))
    }

    #[tool(
        name = "wave_set_marker",
        description = "Places an AI time marker (◆ [AI]) in the Markers panel and waveform timeline."
    )]
    async fn wave_set_marker(
        &self,
        Parameters(p): Parameters<SetMarkerParams>,
    ) -> Result<String, McpError> {
        let _ct = self
            .begin_ai_tool("wave_set_marker", &format!("@{} {}", p.time, p.label))
            .await;
        {
            let mut st = self.state.write().await;
            st.add_marker(p.time, p.label.clone(), true);
        }
        self.finish_ai_tool(
            "wave_set_marker",
            format!("marked @{} '{}'", p.time, p.label),
            true,
        )
        .await;
        Self::json_ok(json!({ "ok": true, "time": p.time, "label": p.label }))
    }

    #[tool(
        name = "wave_search_log",
        description = "Searches the loaded --log simulation/UVM log for matching lines and extracts timestamps."
    )]
    async fn wave_search_log(
        &self,
        Parameters(p): Parameters<SearchLogParams>,
    ) -> Result<String, McpError> {
        let _ct = self.begin_ai_tool("wave_search_log", &p.pattern).await;
        let matches = {
            let st = self.state.read().await;
            st.simlog.search(&p.pattern, p.limit.unwrap_or(50))
        };
        let count = matches.len();
        self.finish_ai_tool("wave_search_log", format!("{count} log line(s)"), true)
            .await;
        Self::json_ok(json!({ "matches": matches, "count": count }))
    }

    #[tool(
        name = "wave_get_rtl",
        description = "Returns a SystemVerilog/Verilog source snippet around file:line from --rtl-dir and focuses the TUI RTL pane when Follow-AI is ON."
    )]
    async fn wave_get_rtl(
        &self,
        Parameters(p): Parameters<GetRtlParams>,
    ) -> Result<String, McpError> {
        let _ct = self
            .begin_ai_tool("wave_get_rtl", &format!("{}:{}", p.file, p.line))
            .await;
        let snippet = {
            let mut st = self.state.write().await;
            let radius = p.radius.unwrap_or(10);
            let mut snip = st.rtl.get_snippet_or_disk(&p.file, p.line, radius);
            if snip.is_none()
                && let Some(ref mut npi) = st.npi
                && let Ok(npi_snip) = npi.get_source(&p.file, p.line, radius)
            {
                snip = Some(npi_snip);
            }
            if snip.is_some() && st.follow_ai {
                let resolved = st
                    .rtl
                    .resolve_file(&p.file)
                    .or_else(|| {
                        let pb = std::path::PathBuf::from(&p.file);
                        pb.is_file().then_some(pb)
                    });
                if let Some(path) = resolved {
                    st.rtl.ensure_file_loaded(&path);
                    st.rtl_focus = Some((path, p.line));
                }
            }
            snip
        };
        match snippet {
            Some(s) => {
                self.finish_ai_tool("wave_get_rtl", format!("{}:{}", s.file, s.center_line), true)
                    .await;
                Self::json_ok(json!(s))
            }
            None => {
                let msg = format!("RTL file '{}' not found in --rtl-dir", p.file);
                self.finish_ai_tool("wave_get_rtl", msg.clone(), false)
                    .await;
                Err(McpError::invalid_params(msg, None))
            }
        }
    }

    #[tool(
        name = "wave_find_rtl_drivers",
        description = "Traces elaborated signal drivers via Verdi NPI (--daidir) when connected, or searches --rtl-dir for declarations, assign, and always_ff/always_comb assignments."
    )]
    async fn wave_find_rtl_drivers(
        &self,
        Parameters(p): Parameters<FindRtlDriversParams>,
    ) -> Result<String, McpError> {
        let _ct = self.begin_ai_tool("wave_find_rtl_drivers", &p.signal).await;
        let drivers = {
            let mut st = self.state.write().await;
            let found = st.find_rtl_drivers(&p.signal);
            if st.follow_ai
                && let Some(first) = found.first()
            {
                let resolved = st.rtl.resolve_file(&first.file).or_else(|| {
                    let pb = std::path::PathBuf::from(&first.file);
                    pb.is_file().then_some(pb)
                });
                if let Some(path) = resolved {
                    st.rtl.ensure_file_loaded(&path);
                    st.rtl_focus = Some((path, first.line));
                }
            }
            found
        };
        let count = drivers.len();
        self.finish_ai_tool(
            "wave_find_rtl_drivers",
            format!("{count} driver/ref(s) for {}", p.signal),
            true,
        )
        .await;
        Self::json_ok(json!({ "signal": p.signal, "matches": drivers }))
    }

    #[tool(
        name = "wave_find_rtl_loads",
        description = "Traces elaborated fan-out loads of a signal across module boundaries via Verdi NPI (--daidir)."
    )]
    async fn wave_find_rtl_loads(
        &self,
        Parameters(p): Parameters<FindRtlLoadsParams>,
    ) -> Result<String, McpError> {
        let _ct = self.begin_ai_tool("wave_find_rtl_loads", &p.signal).await;
        let loads = {
            let mut st = self.state.write().await;
            st.find_rtl_loads(&p.signal)
        };
        let count = loads.len();
        self.finish_ai_tool(
            "wave_find_rtl_loads",
            format!("{count} load(s) for {}", p.signal),
            true,
        )
        .await;
        Self::json_ok(json!({ "signal": p.signal, "matches": loads }))
    }

    #[tool(
        name = "wave_annotate_time",
        description = "Renders inline virtual ghost-text '↳ // [agy] @<time>: <note>' in the waveform pane."
    )]
    async fn wave_annotate_time(
        &self,
        Parameters(p): Parameters<AnnotateTimeParams>,
    ) -> Result<String, McpError> {
        let _ct = self
            .begin_ai_tool("wave_annotate_time", &format!("@{}", p.time))
            .await;
        {
            let mut st = self.state.write().await;
            st.add_annotation(p.time, p.signal.clone(), p.note.clone());
        }
        self.finish_ai_tool(
            "wave_annotate_time",
            format!("annotated @{}: {}", p.time, p.note),
            true,
        )
        .await;
        Self::json_ok(json!({
            "ok": true,
            "time": p.time,
            "signal": p.signal,
            "note": p.note,
        }))
    }

    #[tool(
        name = "wave_log_hypothesis",
        description = "Upserts a ranked root-cause hypothesis (TESTING / RULED OUT / CONFIRMED) and optional unified diff patch in [5] AI Co-Pilot."
    )]
    async fn wave_log_hypothesis(
        &self,
        Parameters(p): Parameters<LogHypothesisParams>,
    ) -> Result<String, McpError> {
        let _ct = self
            .begin_ai_tool("wave_log_hypothesis", &format!("{} [{}]", p.id, p.status))
            .await;
        let status = HypothesisStatus::parse(&p.status);
        {
            let mut st = self.state.write().await;
            st.upsert_hypothesis(p.id.clone(), status, p.summary.clone(), p.patch.clone());
        }
        self.finish_ai_tool(
            "wave_log_hypothesis",
            format!("{} -> {}", p.id, status.label()),
            true,
        )
        .await;
        Self::json_ok(json!({
            "ok": true,
            "id": p.id,
            "status": status.label(),
        }))
    }

    #[tool(
        name = "sim_rerun",
        description = "Gated tool: only enabled when --rerun-cmd is configured. Prompts the user in the TUI approval modal before executing the simulation command and reloading the waveform."
    )]
    async fn sim_rerun(
        &self,
        Parameters(p): Parameters<SimRerunParams>,
    ) -> Result<String, McpError> {
        let cancel = self.begin_ai_tool("sim_rerun", "awaiting user approval").await;
        let (cmd, rx) = {
            let mut st = self.state.write().await;
            let Some(cmd) = st.rerun_cmd.clone() else {
                drop(st);
                let msg = "sim_rerun is disabled (start lazy-wave with --rerun-cmd)".to_string();
                self.finish_ai_tool("sim_rerun", msg.clone(), false).await;
                return Err(McpError::invalid_params(msg, None));
            };
            let (tx, rx) = oneshot::channel();
            st.pending_approval = Some(PendingApproval {
                command: cmd.clone(),
                args: p.args.clone(),
                responder: tx,
            });
            st.modal = ModalState::Approval {
                command: cmd.clone(),
                args: p.args.clone(),
            };
            (cmd, rx)
        };

        let approved = tokio::select! {
            res = rx => res.unwrap_or(false),
            _ = cancel.cancelled() => false,
        };

        if !approved {
            self.finish_ai_tool("sim_rerun", "denied by user".into(), false)
                .await;
            return Self::json_ok(json!({
                "approved": false,
                "message": "Simulation rerun denied or cancelled by user."
            }));
        }

        let full_cmd = match &p.args {
            Some(a) if !a.trim().is_empty() => format!("{cmd} {a}"),
            _ => cmd.clone(),
        };

        let output = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(&full_cmd)
            .output()
            .await
            .map_err(|e| McpError::internal_error(format!("failed to spawn command: {e}"), None))?;

        let exit_code = output.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();

        let reload_ok = if output.status.success() {
            let mut st = self.state.write().await;
            let w_ok = st.wave.reload().is_ok();
            if let Some(ref lp) = st.log_path.clone()
                && let Ok(log) = crate::simlog::SimLog::load_file(lp)
            {
                st.simlog = log;
            }
            w_ok
        } else {
            false
        };

        self.finish_ai_tool(
            "sim_rerun",
            format!("exit={exit_code}, reloaded={reload_ok}"),
            output.status.success(),
        )
        .await;

        Self::json_ok(json!({
            "approved": true,
            "exit_code": exit_code,
            "reloaded": reload_ok,
            "stdout_tail": stdout.chars().rev().take(2000).collect::<String>().chars().rev().collect::<String>(),
            "stderr_tail": stderr.chars().rev().take(2000).collect::<String>().chars().rev().collect::<String>(),
        }))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for LazyWaveMcp {
    fn get_info(&self) -> ServerConfig {
        let mut cfg = ServerConfig::new(ServerCapabilities::builder().enable_tools().build());
        cfg.server_info = Implementation::new("lazy-wave", env!("CARGO_PKG_VERSION"));
        cfg.instructions = Some(
            "Live RTL/DV waveform debugger MCP server. Start with wave_get_context, inspect signals via wave_get_changes / wave_find_transition / wave_find_condition, trace RTL with wave_find_rtl_drivers, and annotate findings live in the user's TUI."
                .to_string(),
        );
        cfg
    }
}

pub fn build_mcp_router(state: Arc<RwLock<AppState>>, cancel: CancellationToken) -> Router {
    let mut cfg = StreamableHttpServerConfig::default();
    cfg.cancellation_token = cancel;
    cfg.json_response = true;

    let web_router = crate::web::build_web_router(state.clone());
    let service = StreamableHttpService::new(
        move || Ok(LazyWaveMcp::new(state.clone())),
        Arc::new(LocalSessionManager::default()),
        cfg,
    );

    web_router.nest_service("/mcp", service)
}
