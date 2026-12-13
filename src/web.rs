use crate::state::{AppState, ControlBaton};
use crate::wave::TransitionDir;
use axum::{
    Json, Router,
    extract::{Query, State},
    response::Html,
    routing::{get, post},
};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

const INDEX_HTML: &str = include_str!("../web/index.html");

#[derive(Debug, Deserialize, Default)]
struct StateQuery {
    max_segments: Option<usize>,
    since: Option<u64>,
}

#[derive(Debug, Deserialize, Default)]
struct ScopesQuery {
    parent: Option<String>,
    filter: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, Default)]
struct LogQuery {
    mode: Option<String>, // "all" | "errors" | "around"
    search: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum WebAction {
    JumpTime {
        time: u64,
        window: Option<u64>,
    },
    SetViewport {
        start: u64,
        end: u64,
    },
    ZoomFit,
    SelectSignal {
        index: usize,
    },
    CycleRadix {
        index: usize,
    },
    AddSignal {
        signal: String,
        group: Option<String>,
    },
    AddScopeSignals {
        scope: String,
        pattern: Option<String>,
        group: Option<String>,
        limit: Option<usize>,
    },
    RemoveSignal {
        signal: String,
    },
    MoveSignal {
        from: usize,
        to: usize,
    },
    SetGroup {
        index: usize,
        group: Option<String>,
    },
    ToggleGroup {
        group: String,
    },
    AddMarker {
        time: u64,
        label: String,
    },
    DeleteMarker {
        index: usize,
    },
    ToggleFollowAi,
    JumpEdge {
        direction: String,
    },
    SearchSignals {
        pattern: String,
        scope: Option<String>,
        limit: Option<usize>,
    },
    SignalsInScope {
        scope: String,
    },
    FindCondition {
        expr: String,
    },
    TraceDrivers {
        signal: String,
    },
    TraceLoads {
        signal: String,
    },
    FocusRtl {
        file: String,
        line: usize,
    },
}

pub fn build_web_router(state: Arc<RwLock<AppState>>) -> Router {
    Router::new()
        .route("/", get(serve_index))
        .route("/api/state", get(get_state))
        .route("/api/scopes", get(get_scopes))
        .route("/api/log", get(get_log))
        .route("/api/action", post(post_action))
        .with_state(state)
}

async fn get_log(
    State(state): State<Arc<RwLock<AppState>>>,
    Query(q): Query<LogQuery>,
) -> Json<Value> {
    let st = state.read().await;
    let mode = q.mode.as_deref().unwrap_or("all");
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(500).clamp(1, 5000);
    let search = q.search.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let total_lines = st.simlog.lines().len();
    let total_errors = st.simlog.errors().len();

    let (matched_total, slice_entries): (usize, Vec<Value>) = if let Some(pat) = search {
        let hits = st.simlog.search(pat, offset.saturating_add(limit).max(1000));
        let count = hits.len();
        let page = hits
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|e| {
                json!({
                    "line_no": e.line_no,
                    "timestamp": e.timestamp,
                    "severity": e.severity.label(),
                    "text": e.text,
                })
            })
            .collect();
        (count, page)
    } else if mode == "errors" {
        let errs = st.simlog.errors();
        let count = errs.len();
        let page = errs
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|e| {
                json!({
                    "line_no": e.line_no,
                    "timestamp": e.timestamp,
                    "severity": e.severity.label(),
                    "text": e.text,
                })
            })
            .collect();
        (count, page)
    } else if mode == "around" {
        let lines = st.simlog.lines_around_time(st.cursor_time, limit.min(200));
        let count = lines.len();
        let page = lines
            .into_iter()
            .map(|e| {
                json!({
                    "line_no": e.line_no,
                    "timestamp": e.timestamp,
                    "severity": e.severity.label(),
                    "text": e.text,
                })
            })
            .collect();
        (count, page)
    } else {
        let all = st.simlog.lines();
        let count = all.len();
        let page = all
            .iter()
            .skip(offset)
            .take(limit)
            .map(|e| {
                json!({
                    "line_no": e.line_no,
                    "timestamp": e.timestamp,
                    "severity": e.severity.label(),
                    "text": e.text,
                })
            })
            .collect();
        (count, page)
    };

    Json(json!({
        "ok": true,
        "mode": mode,
        "offset": offset,
        "limit": limit,
        "total_lines": total_lines,
        "total_errors": total_errors,
        "matched_total": matched_total,
        "lines": slice_entries,
    }))
}

async fn serve_index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

/// Lazy hierarchy tree endpoint: returns only immediate children of `parent`
/// (or filtered matching scopes when `filter` is provided) so 10,000+ instance
/// designs load instantaneously without flooding `/api/state`.
async fn get_scopes(
    State(state): State<Arc<RwLock<AppState>>>,
    Query(q): Query<ScopesQuery>,
) -> Json<Value> {
    let st = state.read().await;
    let limit = q.limit.unwrap_or(200).clamp(1, 2000);
    let filter = q.filter.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let scopes_json: Vec<Value> = if let Some(pat) = filter {
        let re = Regex::new(&format!("(?i){pat}")).ok();
        let pat_lower = pat.to_ascii_lowercase();
        st.scopes
            .iter()
            .filter(|s| {
                let mod_name = st.scope_module_name(&s.full_path).unwrap_or("");
                if let Some(ref r) = re {
                    r.is_match(&s.full_path) || r.is_match(mod_name)
                } else {
                    s.full_path.to_ascii_lowercase().contains(&pat_lower)
                        || mod_name.to_ascii_lowercase().contains(&pat_lower)
                }
            })
            .take(limit)
            .map(|s| {
                json!({
                    "full_path": s.full_path,
                    "name": s.name,
                    "depth": s.depth,
                    "signal_count": s.signal_count,
                    "child_scope_count": s.child_scope_count,
                    "module": st.scope_module_name(&s.full_path),
                })
            })
            .collect()
    } else {
        let parent = q.parent.as_deref().map(str::trim).filter(|s| !s.is_empty());
        st.wave
            .list_scopes(parent, 1)
            .into_iter()
            .take(limit)
            .map(|s| {
                json!({
                    "full_path": s.full_path,
                    "name": s.name,
                    "depth": s.depth,
                    "signal_count": s.signal_count,
                    "child_scope_count": s.child_scope_count,
                    "module": st.scope_module_name(&s.full_path),
                })
            })
            .collect()
    };

    Json(json!({
        "ok": true,
        "parent": q.parent,
        "total_scopes": st.scopes.len(),
        "scopes": scopes_json,
    }))
}

async fn get_state(
    State(state): State<Arc<RwLock<AppState>>>,
    Query(q): Query<StateQuery>,
) -> Json<Value> {
    // Fast-path revision check under a read lock: zero work when idle!
    if let Some(since) = q.since {
        let st = state.read().await;
        if st.revision == since {
            return Json(json!({
                "unchanged": true,
                "revision": st.revision,
            }));
        }
    }

    let max_segments = q.max_segments.unwrap_or(1400).clamp(128, 4000);
    let mut st = state.write().await;

    let revision = st.revision;
    let (min_time, max_time) = st.wave.time_range();
    let cursor_time = st.cursor_time;
    let view_start = st.view_start;
    let view_end = st.view_end.max(view_start + 1);
    let watched = st.watched.clone();
    let smart_names = st.smart_display_names();
    let collapsed_groups = st.collapsed_groups.clone();

    let mut signals_json = Vec::with_capacity(watched.len());
    for (idx, ws) in watched.iter().enumerate() {
        let is_hidden = ws
            .group
            .as_ref()
            .is_some_and(|g| collapsed_groups.contains(g));

        let val_sample = st.wave.get_value_at(&ws.full_path, cursor_time, ws.radix).ok();
        let (value_at_cursor, enum_label_at_cursor, changed_at_cursor, has_x, has_z) =
            match val_sample {
                Some(s) => {
                    let enum_lbl = st
                        .enum_label_for(&ws.full_path, &s.raw_bits)
                        .map(|l| l.to_string());
                    (s.formatted, enum_lbl, s.changed_at_time, s.has_x, s.has_z)
                }
                None => ("?".to_string(), None, false, false, false),
            };

        let segs_json: Vec<Value> = if is_hidden {
            Vec::new()
        } else {
            st.wave
                .canvas_segments(&ws.full_path, view_start, view_end, ws.radix, max_segments)
                .unwrap_or_default()
                .into_iter()
                .map(|seg| {
                    let label = st
                        .enum_label_for(&ws.full_path, &seg.raw_bits)
                        .map(|l| l.to_string())
                        .unwrap_or(seg.formatted);
                    json!({
                        "s": seg.start_time,
                        "e": seg.end_time,
                        "b": seg.raw_bits,
                        "v": label,
                        "x": seg.has_x,
                        "z": seg.has_z,
                        "d": seg.dense,
                    })
                })
                .collect()
        };

        let scope = ws
            .full_path
            .rsplit_once('.')
            .map(|(s, _)| s)
            .unwrap_or("");

        signals_json.push(json!({
            "index": idx,
            "full_path": ws.full_path,
            "scope": scope,
            "display_name": ws.display_name,
            "smart_name": smart_names.get(idx).cloned().unwrap_or_else(|| ws.display_name.clone()),
            "group": ws.group,
            "width": ws.width,
            "radix": ws.radix.as_str(),
            "pinned_by_ai": ws.pinned_by_ai,
            "value_at_cursor": value_at_cursor,
            "enum_label": enum_label_at_cursor,
            "changed_at_cursor": changed_at_cursor,
            "has_x": has_x,
            "has_z": has_z,
            "segments": segs_json,
        }));
    }

    let rtl_json = st.resolve_rtl_target_for_selected().and_then(|(path, line)| {
        let p_str = path.to_string_lossy().to_string();
        st.rtl.get_snippet_or_disk(&p_str, line, 14).map(|snip| {
            json!({
                "file": snip.file,
                "center_line": snip.center_line,
                "lines": snip.lines,
            })
        })
    });

    let simlog_lines: Vec<Value> = st
        .simlog
        .lines_around_time(cursor_time, 60)
        .into_iter()
        .map(|e| {
            json!({
                "line_no": e.line_no,
                "timestamp": e.timestamp,
                "severity": e.severity.label(),
                "text": e.text,
            })
        })
        .collect();

    let (baton_owner, baton_tool) = match &st.baton {
        ControlBaton::User => ("USER", None),
        ControlBaton::Ai { tool } => ("AI", Some(tool.as_str())),
    };

    let feed_tail: Vec<_> = st.agent_feed.iter().rev().take(50).cloned().collect();
    let collapsed_list: Vec<String> = collapsed_groups.into_iter().collect();

    let fname = st
        .wave_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| st.wave_path.display().to_string());

    Json(json!({
        "unchanged": false,
        "revision": revision,
        "file": fname,
        "format": st.wave.format_name(),
        "timescale": st.wave.timescale_str(),
        "time_unit": st.wave.time_unit_suffix(),
        "min_time": min_time,
        "max_time": max_time,
        "cursor_time": cursor_time,
        "view_start": view_start,
        "view_end": view_end,
        "follow_ai": st.follow_ai,
        "baton": { "owner": baton_owner, "tool": baton_tool },
        "ai_goal": st.ai_goal,
        "daidir": st.daidir.as_ref().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().to_string()),
        "npi_status": st.npi.as_ref().map(|n| n.status().label()),
        "selected_signal_idx": st.selected_signal_idx,
        "loaded_signals": st.wave.loaded_signal_count(),
        "total_signals": st.wave.total_signal_count(),
        "total_scopes": st.scopes.len(),
        "mcp_call_count": st.mcp_call_count,
        "collapsed_groups": collapsed_list,
        "signals": signals_json,
        "markers": st.markers,
        "annotations": st.annotations,
        "hypotheses": st.hypotheses,
        "agent_feed": feed_tail,
        "triggers": st.triggers,
        "rtl": rtl_json,
        "simlog": simlog_lines,
        "simlog_total_lines": st.simlog.lines().len(),
        "simlog_error_count": st.simlog.errors().len(),
    }))
}

async fn post_action(
    State(state): State<Arc<RwLock<AppState>>>,
    Json(action): Json<WebAction>,
) -> Json<Value> {
    let mut st = state.write().await;
    match action {
        WebAction::JumpTime { time, window } => {
            st.jump_time(time, window);
            Json(json!({
                "ok": true,
                "revision": st.revision,
                "cursor_time": st.cursor_time,
                "view_start": st.view_start,
                "view_end": st.view_end,
            }))
        }
        WebAction::SetViewport { start, end } => {
            let (t_min, t_max) = st.wave.time_range();
            let s = start.clamp(t_min, t_max.max(t_min));
            let e = end.clamp(s + 1, t_max.max(s + 1));
            st.view_start = s;
            st.view_end = e;
            st.bump_revision();
            Json(json!({ "ok": true, "revision": st.revision, "view_start": s, "view_end": e }))
        }
        WebAction::ZoomFit => {
            let (t_min, t_max) = st.wave.time_range();
            st.view_start = t_min;
            st.view_end = t_max.max(t_min + 1);
            st.bump_revision();
            Json(json!({ "ok": true, "revision": st.revision, "view_start": st.view_start, "view_end": st.view_end }))
        }
        WebAction::SelectSignal { index } => {
            if index < st.watched.len() {
                st.selected_signal_idx = index;
                st.rtl_focus = None;
                st.bump_revision();
            }
            Json(json!({ "ok": true, "revision": st.revision, "selected_signal_idx": st.selected_signal_idx }))
        }
        WebAction::CycleRadix { index } => {
            if let Some(ws) = st.watched.get_mut(index) {
                ws.radix = ws.radix.next();
                let rad = ws.radix.as_str().to_string();
                st.bump_revision();
                return Json(json!({ "ok": true, "revision": st.revision, "radix": rad }));
            }
            Json(json!({ "ok": false, "error": "invalid signal index" }))
        }
        WebAction::AddSignal { signal, group } => {
            match st.add_watched_signal_in_group(&signal, None, false, group) {
                Ok(ws) => Json(json!({ "ok": true, "revision": st.revision, "signal": ws })),
                Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
            }
        }
        WebAction::AddScopeSignals {
            scope,
            pattern,
            group,
            limit,
        } => {
            let added = st.add_signals_in_scope(
                &scope,
                pattern.as_deref(),
                group,
                limit.unwrap_or(64),
            );
            Json(json!({ "ok": true, "revision": st.revision, "added": added }))
        }
        WebAction::RemoveSignal { signal } => {
            let removed = st.remove_watched_signal(&signal);
            Json(json!({ "ok": true, "revision": st.revision, "removed": removed }))
        }
        WebAction::MoveSignal { from, to } => {
            let moved = st.move_watched_signal(from, to);
            Json(json!({ "ok": moved, "revision": st.revision }))
        }
        WebAction::SetGroup { index, group } => {
            let ok = st.set_signal_group(index, group);
            Json(json!({ "ok": ok, "revision": st.revision }))
        }
        WebAction::ToggleGroup { group } => {
            let collapsed = st.toggle_group_collapsed(&group);
            Json(json!({ "ok": true, "revision": st.revision, "collapsed": collapsed }))
        }
        WebAction::AddMarker { time, label } => {
            let lbl = if label.trim().is_empty() {
                format!("M@{}", st.wave.format_time(time))
            } else {
                label
            };
            st.add_marker(time, lbl, false);
            Json(json!({ "ok": true, "revision": st.revision }))
        }
        WebAction::DeleteMarker { index } => {
            if index < st.markers.len() {
                st.markers.remove(index);
                st.bump_revision();
            }
            Json(json!({ "ok": true, "revision": st.revision }))
        }
        WebAction::ToggleFollowAi => {
            st.follow_ai = !st.follow_ai;
            st.bump_revision();
            Json(json!({ "ok": true, "revision": st.revision, "follow_ai": st.follow_ai }))
        }
        WebAction::JumpEdge { direction } => {
            let dir = TransitionDir::parse(Some(&direction));
            let Some(sig) = st.selected_signal().cloned() else {
                return Json(json!({ "ok": false, "error": "no signal selected" }));
            };
            let cur = st.cursor_time;
            match st.wave.find_transition(&sig.full_path, cur, dir, None) {
                Ok(Some(m)) => {
                    st.jump_time(m.time, None);
                    Json(json!({ "ok": true, "revision": st.revision, "time": m.time, "value": m.value }))
                }
                Ok(None) => Json(json!({ "ok": false, "error": "no further transition" })),
                Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
            }
        }
        WebAction::SearchSignals {
            pattern,
            scope,
            limit,
        } => {
            let matches = st
                .wave
                .search_signals(&pattern, scope.as_deref(), limit.unwrap_or(80));
            Json(json!({ "ok": true, "matches": matches }))
        }
        WebAction::SignalsInScope { scope } => {
            let sigs = st.wave.signals_in_scope(&scope);
            Json(json!({ "ok": true, "signals": sigs }))
        }
        WebAction::FindCondition { expr } => {
            match st.execute_value_or_condition_search(&expr, 200) {
                Ok(outcome) => Json(json!({
                    "ok": true,
                    "revision": st.revision,
                    "expr": outcome.expr,
                    "count": outcome.matches.len(),
                    "matched_index": outcome.matched_index,
                    "jumped_time": outcome.jumped_time,
                    "status": outcome.status_line,
                    "matches": outcome.matches,
                })),
                Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
            }
        }
        WebAction::TraceDrivers { signal } => {
            let matches = st.find_rtl_drivers(&signal);
            if let Some(first) = matches.first() {
                focus_rtl_path(&mut st, &first.file, first.line);
            }
            // Extract candidate signal names referenced in driver RHS inside same scope for 1-click pinning
            let scope = st
                .wave
                .resolve_signal(&signal)
                .map(|m| m.scope)
                .unwrap_or_default();
            let candidates = extract_candidate_signals(&st, &matches, &scope, &signal);
            Json(json!({
                "ok": true,
                "revision": st.revision,
                "signal": signal,
                "matches": matches,
                "candidate_signals": candidates,
            }))
        }
        WebAction::TraceLoads { signal } => {
            let matches = st.find_rtl_loads(&signal);
            if let Some(first) = matches.first() {
                focus_rtl_path(&mut st, &first.file, first.line);
            }
            let scope = st
                .wave
                .resolve_signal(&signal)
                .map(|m| m.scope)
                .unwrap_or_default();
            let candidates = extract_candidate_signals(&st, &matches, &scope, &signal);
            Json(json!({
                "ok": true,
                "revision": st.revision,
                "signal": signal,
                "matches": matches,
                "candidate_signals": candidates,
            }))
        }
        WebAction::FocusRtl { file, line } => {
            let ok = focus_rtl_path(&mut st, &file, line);
            Json(json!({ "ok": ok, "revision": st.revision }))
        }
    }
}

fn focus_rtl_path(st: &mut AppState, file: &str, line: usize) -> bool {
    let resolved = st.rtl.resolve_file(file).or_else(|| {
        let pb = PathBuf::from(file);
        pb.is_file().then_some(pb)
    });
    if let Some(path) = resolved {
        st.rtl.ensure_file_loaded(&path);
        st.rtl_focus = Some((path, line));
        st.bump_revision();
        true
    } else {
        false
    }
}

/// Scans driver/load RTL expressions for identifiers that correspond to real signals
/// in the waveform (preferring the same instance scope) so the UI can offer 1-click "+ Add Driver Signal".
fn extract_candidate_signals(
    st: &AppState,
    matches: &[crate::rtl::RtlDriverMatch],
    scope: &str,
    self_signal: &str,
) -> Vec<String> {
    let ident_re = Regex::new(r"\b([a-zA-Z_][a-zA-Z0-9_]*)\b").unwrap();
    let self_full = st
        .wave
        .resolve_signal(self_signal)
        .map(|m| m.full_path)
        .unwrap_or_else(|_| self_signal.to_string());
    let mut found = Vec::new();
    for m in matches.iter().take(6) {
        let code = m.text.split("//").next().unwrap_or(&m.text);
        for cap in ident_re.captures_iter(code) {
            let word = &cap[1];
            let scoped = if scope.is_empty() {
                word.to_string()
            } else {
                format!("{scope}.{word}")
            };
            if let Ok(meta) = st.wave.resolve_signal(&scoped)
                && meta.full_path != self_full
                && !found.contains(&meta.full_path)
            {
                found.push(meta.full_path);
                if found.len() >= 8 {
                    return found;
                }
            }
        }
    }
    found
}
