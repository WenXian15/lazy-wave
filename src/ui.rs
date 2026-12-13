use crate::modal::render_modal;
use crate::simlog::LogSeverity;
use crate::state::{
    AppState, BottomPaneMode, ControlBaton, FocusPanel, HypothesisStatus, PaneExpansion,
};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, Paragraph, Wrap},
};

pub fn draw(f: &mut Frame, state: &mut AppState) {
    state.kitty_viewport = None;
    if !state.watched.is_empty() {
        let paths: Vec<String> = state.watched.iter().map(|w| w.full_path.clone()).collect();
        let lo = state.view_start.min(state.cursor_time);
        let hi = state.view_end.max(state.cursor_time);
        let _ = state
            .wave
            .ensure_loaded_many_range_preferred(&paths, &[], lo, hi);
    }
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(8), Constraint::Length(1)])
        .split(f.area());

    let main_area = outer[0];
    let footer_area = outer[1];

    let sidebar_focused = matches!(
        state.focus,
        FocusPanel::Session
            | FocusPanel::Hierarchy
            | FocusPanel::Signals
            | FocusPanel::Markers
            | FocusPanel::AiCopilot
    );

    match state.expansion {
        PaneExpansion::Fullscreen => {
            if sidebar_focused && state.focus != FocusPanel::AiCopilot {
                draw_sidebar(f, main_area, state);
            } else {
                draw_right_pane(f, main_area, state);
            }
        }
        PaneExpansion::Half => {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(main_area);
            draw_sidebar(f, cols[0], state);
            draw_right_pane(f, cols[1], state);
        }
        PaneExpansion::Normal => {
            let cols = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(35), Constraint::Percentage(65)])
                .split(main_area);
            draw_sidebar(f, cols[0], state);
            draw_right_pane(f, cols[1], state);
        }
    }

    draw_footer(f, footer_area, state);
    render_modal(f, state);
}

fn panel_border_style(focused: bool, ai_active: bool) -> Style {
    if focused {
        if ai_active {
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD)
        }
    } else if ai_active {
        Style::default().fg(Color::LightMagenta)
    } else {
        Style::default().fg(Color::DarkGray)
    }
}

fn draw_sidebar(f: &mut Frame, area: Rect, state: &mut AppState) {
    let active_sidebar = match state.focus {
        FocusPanel::Waveform | FocusPanel::BottomPane => FocusPanel::Signals,
        other => other,
    };

    let c = |panel: FocusPanel| {
        if active_sidebar == panel {
            Constraint::Min(8)
        } else {
            Constraint::Length(3)
        }
    };

    let panels = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            c(FocusPanel::Session),
            c(FocusPanel::Hierarchy),
            c(FocusPanel::Signals),
            c(FocusPanel::Markers),
            c(FocusPanel::AiCopilot),
        ])
        .split(area);

    draw_panel_session(f, panels[0], state);
    draw_panel_hierarchy(f, panels[1], state);
    draw_panel_signals(f, panels[2], state);
    draw_panel_markers(f, panels[3], state);
    draw_panel_ai(f, panels[4], state);
}

fn draw_panel_session(f: &mut Frame, area: Rect, state: &AppState) {
    let focused = state.focus == FocusPanel::Session;
    let ai_active = matches!(state.baton, ControlBaton::Ai { .. });
    let block = Block::default()
        .title(" [1] Session & Baton ")
        .borders(Borders::ALL)
        .border_style(panel_border_style(focused, ai_active));

    let fname = state
        .wave_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| state.wave_path.display().to_string());
    let (t_min, t_max) = state.wave.time_range();

    let npi_badge = state.npi.as_ref().map(|n| {
        let db = n
            .daidir()
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| n.daidir().display().to_string());
        format!("KDB: {db} • NPI: {}", n.status().label())
    });

    let npi_short = state.npi.as_ref().map(|n| {
        if n.is_active() {
            "NPI:active".to_string()
        } else {
            "NPI:idle".to_string()
        }
    });

    let lines = if area.height <= 3 {
        let mut spans = vec![
            Span::styled(fname, Style::default().fg(Color::White)),
            Span::styled(
                format!(
                    " • {} • {}",
                    state.wave.format_name(),
                    state.wave.timescale_str()
                ),
                Style::default().fg(Color::DarkGray),
            ),
        ];
        if let Some(ref ns) = npi_short {
            spans.push(Span::styled(
                format!(" • {ns}"),
                Style::default().fg(Color::Cyan),
            ));
        }
        vec![Line::from(spans)]
    } else {
        let mut v = vec![
            Line::from(format!(
                "File: {} ({})",
                fname,
                state.wave.format_name()
            )),
            Line::from(format!(
                "Scale: {}  Range: {}..{}",
                state.wave.timescale_str(),
                state.wave.format_time(t_min),
                state.wave.format_time(t_max)
            )),
            Line::from(format!(
                "Cursor: {}  Signals: {}/{} loaded",
                state.wave.format_time(state.cursor_time),
                state.wave.loaded_signal_count(),
                state.wave.total_signal_count()
            )),
            Line::from(format!(
                "Web: http://{}/  |  MCP: /mcp",
                state.mcp_addr
            )),
        ];
        if let Some(nb) = npi_badge {
            v.push(Line::from(Span::styled(
                nb,
                Style::default().fg(Color::Cyan),
            )));
        }
        v.push(Line::from(vec![
            Span::styled("Goal: ", Style::default().fg(Color::Cyan)),
            Span::raw(state.ai_goal.clone()),
        ]));
        v
    };

    f.render_widget(Paragraph::new(lines).block(block).wrap(Wrap { trim: true }), area);
}

fn draw_panel_hierarchy(f: &mut Frame, area: Rect, state: &AppState) {
    let focused = state.focus == FocusPanel::Hierarchy;
    let ai_active = matches!(state.baton, ControlBaton::Ai { .. });
    let tab_labels = ["Hierarchy", "Signals", "Log Errors"];
    let vis_indices = state.visible_scope_indices();
    let uvm_tag = if state.hide_uvm_scopes { " No-UVM" } else { "" };
    let title = if !state.scope_filter.trim().is_empty() && state.hierarchy_tab == 0 {
        let mode_short = match state.scope_filter_mode {
            crate::state::ScopeFilterMode::All => "All",
            crate::state::ScopeFilterMode::Instance => "Inst",
            crate::state::ScopeFilterMode::Module => "Mod",
        };
        format!(
            " [2] [Hier {mode_short}:\"{}\" {}/{}{uvm_tag}] ",
            state.scope_filter.trim(),
            vis_indices.len(),
            state.scopes.len()
        )
    } else {
        format!(
            " [2] {}{uvm_tag} ",
            tab_labels
                .iter()
                .enumerate()
                .map(|(i, name)| if i == state.hierarchy_tab {
                    format!("[{name}]")
                } else {
                    (*name).to_string()
                })
                .collect::<Vec<_>>()
                .join("─")
        )
    };
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(panel_border_style(focused, ai_active));

    if area.height <= 3 {
        let summary = if let Some(s) = state.visible_scope_at(state.selected_scope_idx) {
            format!(
                "> {} ({} sig) • {} log err",
                s.full_path,
                s.signal_count,
                state.simlog.errors().len()
            )
        } else if !state.scope_filter.trim().is_empty() {
            format!("0 scopes match '{}'", state.scope_filter.trim())
        } else {
            "No scopes".to_string()
        };
        f.render_widget(Paragraph::new(summary).block(block), area);
        return;
    }

    let max_rows = area.height.saturating_sub(2) as usize;
    let items: Vec<ListItem> = match state.hierarchy_tab {
        0 => {
            if vis_indices.is_empty() {
                vec![
                    ListItem::new(format!(
                        "No scopes match '{}' ('f' filter, 'c' clear, 'u' UVM toggle)",
                        state.scope_filter.trim()
                    ))
                    .style(Style::default().fg(Color::DarkGray)),
                ]
            } else {
                let filtering = !state.scope_filter.trim().is_empty();
                let start = scroll_window(state.selected_scope_idx, vis_indices.len(), max_rows);
                vis_indices
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(max_rows)
                    .map(|(i, &real_idx)| {
                        let s = &state.scopes[real_idx];
                        let marker = if i == state.selected_scope_idx { ">" } else { " " };
                        let mod_suffix = state
                            .scope_module_name(&s.full_path)
                            .map(|m| format!(" : {m}"))
                            .unwrap_or_default();
                        let text = if filtering {
                            format!("{marker}{}{mod_suffix} ({} sig)", s.full_path, s.signal_count)
                        } else {
                            let indent = "  ".repeat(s.depth);
                            let icon = if s.child_scope_count > 0 {
                                if state.expanded_scopes.contains(&s.full_path) {
                                    "▾ "
                                } else {
                                    "▸ "
                                }
                            } else {
                                "  "
                            };
                            format!(
                                "{marker}{indent}{icon}{}{mod_suffix} ({} sig)",
                                s.name, s.signal_count
                            )
                        };
                        let style = if i == state.selected_scope_idx && focused {
                            Style::default().fg(Color::Black).bg(Color::Green)
                        } else if !filtering
                            && s.child_scope_count > 0
                            && !state.expanded_scopes.contains(&s.full_path)
                        {
                            Style::default().fg(Color::Cyan)
                        } else {
                            Style::default().fg(Color::White)
                        };
                        ListItem::new(text).style(style)
                    })
                    .collect()
            }
        }
        1 => {
            let start = scroll_window(
                state.selected_scope_sig_idx,
                state.scope_signals.len(),
                max_rows,
            );
            state
                .scope_signals
                .iter()
                .enumerate()
                .skip(start)
                .take(max_rows)
                .map(|(i, sig)| {
                    let watched = state
                        .watched
                        .iter()
                        .any(|w| w.full_path == sig.full_path);
                    let pin = if watched { "+" } else { " " };
                    let sel = if i == state.selected_scope_sig_idx { ">" } else { " " };
                    let text = format!("{sel}{pin} {} ({}b)", sig.display_name, sig.width);
                    let style = if i == state.selected_scope_sig_idx && focused {
                        Style::default().fg(Color::Black).bg(Color::Green)
                    } else if watched {
                        Style::default().fg(Color::Cyan)
                    } else {
                        Style::default().fg(Color::White)
                    };
                    ListItem::new(text).style(style)
                })
                .collect()
        }
        _ => {
            let errs = state.simlog.errors();
            if errs.is_empty() {
                vec![ListItem::new("No log errors loaded (--log)").style(Style::default().fg(Color::DarkGray))]
            } else {
                let start = scroll_window(state.selected_log_err_idx, errs.len(), max_rows);
                errs.iter()
                    .enumerate()
                    .skip(start)
                    .take(max_rows)
                    .map(|(i, e)| {
                        let ts = e
                            .timestamp
                            .map(|t| format!("@{} ", state.wave.format_time(t)))
                            .unwrap_or_default();
                        let sev_color = match e.severity {
                            LogSeverity::Fatal | LogSeverity::Error => Color::Red,
                            LogSeverity::Warning => Color::Yellow,
                            LogSeverity::Info => Color::Gray,
                        };
                        let style = if i == state.selected_log_err_idx && focused {
                            Style::default().fg(Color::Black).bg(Color::Yellow)
                        } else {
                            Style::default().fg(sev_color)
                        };
                        ListItem::new(format!("[{}] {ts}{}", e.severity.label(), e.text))
                            .style(style)
                    })
                    .collect()
            }
        }
    };

    f.render_widget(List::new(items).block(block), area);
}

fn draw_panel_signals(f: &mut Frame, area: Rect, state: &mut AppState) {
    let focused = state.focus == FocusPanel::Signals;
    let ai_active = matches!(state.baton, ControlBaton::Ai { .. });
    let tab_labels = ["Watchlist", "Changed @ T"];
    let cur_radix = state
        .selected_signal()
        .map(|s| s.radix.as_str())
        .unwrap_or("hex");
    let title = format!(
        " [3] {} ({cur_radix}) ",
        tab_labels
            .iter()
            .enumerate()
            .map(|(i, name)| if i == state.signals_tab {
                format!("[{name}]")
            } else {
                (*name).to_string()
            })
            .collect::<Vec<_>>()
            .join("─")
    );
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(panel_border_style(focused, ai_active));

    let cursor_t = state.cursor_time;
    let watched_clone = state.watched.clone();
    let mut rows = Vec::with_capacity(watched_clone.len());
    for (idx, ws) in watched_clone.iter().enumerate() {
        let sample = state
            .wave
            .get_value_at(&ws.full_path, cursor_t, ws.radix)
            .ok();
        let (val_str, changed, has_x, has_z) = match sample {
            Some(s) => {
                let display_val = match state.enum_label_for(&ws.full_path, &s.raw_bits) {
                    Some(lbl) => format!("{lbl} ({})", s.formatted),
                    None => s.formatted,
                };
                (display_val, s.changed_at_time, s.has_x, s.has_z)
            }
            None => ("?".to_string(), false, false, false),
        };
        if state.signals_tab == 1 && !changed {
            continue;
        }
        rows.push((idx, ws, val_str, changed, has_x, has_z));
    }

    if area.height <= 3 {
        let changed_cnt = rows.iter().filter(|r| r.3).count();
        let text = format!("{} watched • {} changed @ T", state.watched.len(), changed_cnt);
        f.render_widget(Paragraph::new(text).block(block), area);
        return;
    }

    let max_rows = area.height.saturating_sub(2) as usize;
    let start = scroll_window(state.selected_signal_idx, rows.len(), max_rows);

    let items: Vec<ListItem> = rows
        .into_iter()
        .skip(start)
        .take(max_rows)
        .map(|(orig_idx, ws, val_str, changed, has_x, has_z)| {
            let is_sel = orig_idx == state.selected_signal_idx;
            let sel_prefix = if is_sel { ">" } else { " " };
            let chg_prefix = if changed { "*" } else { " " };
            let ai_tag = if ws.pinned_by_ai { "[AI] " } else { "" };

            let val_style = if has_x {
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
            } else if has_z {
                Style::default()
                    .fg(Color::Magenta)
                    .add_modifier(Modifier::BOLD)
            } else if changed {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Green)
            };

            let name_style = if is_sel && focused {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Green)
                    .add_modifier(Modifier::BOLD)
            } else if ws.pinned_by_ai {
                Style::default().fg(Color::LightMagenta)
            } else if changed {
                Style::default().fg(Color::Yellow)
            } else {
                Style::default().fg(Color::White)
            };

            let name_col = format!("{sel_prefix}{chg_prefix} {ai_tag}{}", ws.display_name);
            let line = Line::from(vec![
                Span::styled(format!("{name_col:<20} "), name_style),
                Span::styled(format!("= {val_str}"), val_style),
            ]);
            ListItem::new(line)
        })
        .collect();

    if items.is_empty() {
        let empty_msg = if state.signals_tab == 1 {
            "No watched signals toggled at current T"
        } else {
            "Empty — press '2' (Hierarchy) or '/' (Search) to add signals"
        };
        f.render_widget(
            Paragraph::new(empty_msg)
                .style(Style::default().fg(Color::DarkGray))
                .block(block),
            area,
        );
    } else {
        f.render_widget(List::new(items).block(block), area);
    }
}

fn draw_panel_markers(f: &mut Frame, area: Rect, state: &AppState) {
    let focused = state.focus == FocusPanel::Markers;
    let ai_active = matches!(state.baton, ControlBaton::Ai { .. });
    let tab_labels = ["Markers", "Triggers"];
    let title = format!(
        " [4] {} ",
        tab_labels
            .iter()
            .enumerate()
            .map(|(i, name)| if i == state.markers_tab {
                format!("[{name}]")
            } else {
                (*name).to_string()
            })
            .collect::<Vec<_>>()
            .join("─")
    );
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(panel_border_style(focused, ai_active));

    if area.height <= 3 {
        let preview = if state.markers.is_empty() {
            format!("0 markers • {} triggers", state.triggers.len())
        } else {
            state
                .markers
                .iter()
                .take(2)
                .map(|m| {
                    let icon = if m.by_ai { "◆[AI]" } else { "●" };
                    format!("{icon} {}", state.wave.format_time(m.time))
                })
                .collect::<Vec<_>>()
                .join("  ")
        };
        f.render_widget(Paragraph::new(preview).block(block), area);
        return;
    }

    let max_rows = area.height.saturating_sub(2) as usize;
    let items: Vec<ListItem> = if state.markers_tab == 0 {
        if state.markers.is_empty() {
            vec![ListItem::new("Press 'm' to drop a marker at cursor T").style(Style::default().fg(Color::DarkGray))]
        } else {
            let start = scroll_window(state.selected_marker_idx, state.markers.len(), max_rows);
            state
                .markers
                .iter()
                .enumerate()
                .skip(start)
                .take(max_rows)
                .map(|(i, m)| {
                    let icon = if m.by_ai { "◆ [AI]" } else { "●" };
                    let sel = if i == state.selected_marker_idx { ">" } else { " " };
                    let style = if i == state.selected_marker_idx && focused {
                        Style::default().fg(Color::Black).bg(Color::Cyan)
                    } else if m.by_ai {
                        Style::default().fg(Color::Magenta)
                    } else {
                        Style::default().fg(Color::Cyan)
                    };
                    ListItem::new(format!(
                        "{sel} {icon} {} — {}",
                        state.wave.format_time(m.time),
                        m.label
                    ))
                    .style(style)
                })
                .collect()
        }
    } else if state.triggers.is_empty() {
        vec![ListItem::new("Press ':' to search a condition expression").style(Style::default().fg(Color::DarkGray))]
    } else {
        let start = scroll_window(state.selected_trigger_idx, state.triggers.len(), max_rows);
        state
            .triggers
            .iter()
            .enumerate()
            .skip(start)
            .take(max_rows)
            .map(|(i, tr)| {
                let sel = if i == state.selected_trigger_idx { ">" } else { " " };
                let style = if i == state.selected_trigger_idx && focused {
                    Style::default().fg(Color::Black).bg(Color::Yellow)
                } else {
                    Style::default().fg(Color::Yellow)
                };
                ListItem::new(format!("{sel} {} ({} hits)", tr.expr, tr.matches.len())).style(style)
            })
            .collect()
    };

    f.render_widget(List::new(items).block(block), area);
}

fn draw_panel_ai(f: &mut Frame, area: Rect, state: &AppState) {
    let focused = state.focus == FocusPanel::AiCopilot;
    let ai_active = matches!(state.baton, ControlBaton::Ai { .. });
    let tab_labels = ["Agent Feed", "Hypotheses", "MCP Log"];
    let title = format!(
        " [5] {} ",
        tab_labels
            .iter()
            .enumerate()
            .map(|(i, name)| if i == state.ai_tab {
                format!("[{name}]")
            } else {
                (*name).to_string()
            })
            .collect::<Vec<_>>()
            .join("─")
    );
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(panel_border_style(focused, ai_active));

    if area.height <= 3 {
        let summary = format!(
            "{} hypotheses • {} MCP calls",
            state.hypotheses.len(),
            state.mcp_call_count
        );
        f.render_widget(Paragraph::new(summary).block(block), area);
        return;
    }

    let max_rows = area.height.saturating_sub(2) as usize;
    let items: Vec<ListItem> = match state.ai_tab {
        0 => {
            if state.agent_feed.is_empty() {
                vec![ListItem::new("No MCP tool calls yet").style(Style::default().fg(Color::DarkGray))]
            } else {
                let start = state.agent_feed.len().saturating_sub(max_rows);
                state
                    .agent_feed
                    .iter()
                    .skip(start)
                    .map(|e| {
                        let badge_style = if e.ok {
                            Style::default().fg(Color::Green)
                        } else {
                            Style::default().fg(Color::Red)
                        };
                        ListItem::new(Line::from(vec![
                            Span::styled(format!("#{} ", e.seq), Style::default().fg(Color::DarkGray)),
                            Span::styled(format!("{} ", e.tool), badge_style),
                            Span::raw(&e.summary),
                        ]))
                    })
                    .collect()
            }
        }
        1 => {
            if state.hypotheses.is_empty() {
                vec![ListItem::new("No hypotheses logged by agy yet").style(Style::default().fg(Color::DarkGray))]
            } else {
                state
                    .hypotheses
                    .iter()
                    .enumerate()
                    .take(max_rows)
                    .map(|(i, h)| {
                        let color = match h.status {
                            HypothesisStatus::Confirmed => Color::Green,
                            HypothesisStatus::Testing => Color::Yellow,
                            HypothesisStatus::RuledOut => Color::DarkGray,
                        };
                        let sel = if i == state.selected_hypothesis_idx {
                            ">"
                        } else {
                            " "
                        };
                        let style = if i == state.selected_hypothesis_idx && focused {
                            Style::default().fg(Color::Black).bg(color)
                        } else {
                            Style::default().fg(color)
                        };
                        ListItem::new(format!(
                            "{sel} [{}] {}: {}",
                            h.status.label(),
                            h.id,
                            h.summary
                        ))
                        .style(style)
                    })
                    .collect()
            }
        }
        _ => {
            if state.mcp_log.is_empty() {
                vec![ListItem::new("MCP transport idle").style(Style::default().fg(Color::DarkGray))]
            } else {
                let start = state.mcp_log.len().saturating_sub(max_rows);
                state
                    .mcp_log
                    .iter()
                    .skip(start)
                    .map(|l| ListItem::new(l.clone()).style(Style::default().fg(Color::Gray)))
                    .collect()
            }
        }
    };

    f.render_widget(List::new(items).block(block), area);
}

fn draw_right_pane(f: &mut Frame, area: Rect, state: &mut AppState) {
    let (top_area, bottom_area) = match state.bottom_pane {
        BottomPaneMode::Hidden => (area, None),
        BottomPaneMode::RtlSource | BottomPaneMode::SimLog => {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Percentage(65), Constraint::Percentage(35)])
                .split(area);
            (chunks[0], Some(chunks[1]))
        }
    };

    if state.focus == FocusPanel::AiCopilot {
        draw_ai_analysis_view(f, top_area, state);
    } else {
        draw_waveform_view(f, top_area, state);
    }

    if let Some(b_area) = bottom_area {
        match state.bottom_pane {
            BottomPaneMode::RtlSource => draw_rtl_pane(f, b_area, state),
            BottomPaneMode::SimLog => draw_simlog_pane(f, b_area, state),
            BottomPaneMode::Hidden => {}
        }
    }
}

fn draw_ai_analysis_view(f: &mut Frame, area: Rect, state: &AppState) {
    let ai_active = matches!(state.baton, ControlBaton::Ai { .. });
    let block = Block::default()
        .title(" [0] AI Analysis & Proposed Patches ")
        .borders(Borders::ALL)
        .border_style(panel_border_style(true, ai_active));

    if state.hypotheses.is_empty() {
        let msg = vec![
            Line::from(Span::styled(
                "No AI hypotheses or patches logged yet.",
                Style::default().fg(Color::DarkGray),
            )),
            Line::from(""),
            Line::from(format!(
                "Connect agy to http://{}/mcp and ask it to analyze this waveform.",
                state.mcp_addr
            )),
        ];
        f.render_widget(Paragraph::new(msg).block(block).wrap(Wrap { trim: false }), area);
        return;
    }

    let mut lines: Vec<Line> = Vec::new();
    for (i, h) in state.hypotheses.iter().enumerate() {
        let color = match h.status {
            HypothesisStatus::Confirmed => Color::Green,
            HypothesisStatus::Testing => Color::Yellow,
            HypothesisStatus::RuledOut => Color::DarkGray,
        };
        let marker = if i == state.selected_hypothesis_idx {
            "▶ "
        } else {
            "  "
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!("{marker}[{}] {} ", h.status.label(), h.id),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(&h.summary, Style::default().fg(Color::White)),
        ]));

        if let Some(ref patch) = h.patch {
            lines.push(Line::from(Span::styled(
                "  --- Proposed Patch ---",
                Style::default().fg(Color::Cyan),
            )));
            for pl in patch.lines() {
                let pstyle = if pl.starts_with('+') && !pl.starts_with("+++") {
                    Style::default().fg(Color::Green)
                } else if pl.starts_with('-') && !pl.starts_with("---") {
                    Style::default().fg(Color::Red)
                } else if pl.starts_with("@@") {
                    Style::default().fg(Color::Cyan)
                } else {
                    Style::default().fg(Color::Gray)
                };
                lines.push(Line::from(Span::styled(format!("  {pl}"), pstyle)));
            }
        }
        lines.push(Line::from(""));
    }

    f.render_widget(
        Paragraph::new(lines).block(block).wrap(Wrap { trim: false }),
        area,
    );
}

fn draw_waveform_view(f: &mut Frame, area: Rect, state: &mut AppState) {
    let focused = state.focus == FocusPanel::Waveform;
    let ai_active = matches!(state.baton, ControlBaton::Ai { .. });
    let follow_badge = if state.follow_ai {
        "Follow:ON"
    } else {
        "Follow:OFF"
    };
    let use_kitty = state.kitty_graphics && matches!(state.modal, crate::state::ModalState::None);
    let mode_badge = if use_kitty {
        "Kitty Pixel"
    } else if state.wave_compact {
        "Compact"
    } else {
        "Crisp"
    };
    let title = format!(
        " [0] Waveform: T={}  [{}..{}]  [{} | {}] ",
        state.wave.format_time(state.cursor_time),
        state.wave.format_time(state.view_start),
        state.wave.format_time(state.view_end),
        follow_badge,
        mode_badge
    );
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(panel_border_style(focused, ai_active));
    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.width < 30 || inner.height < 4 {
        return;
    }

    if state.watched.is_empty() {
        state.kitty_viewport = None;
        let hint_lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                "  No signals watched (0 loaded — fast startup).",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(vec![
                Span::styled("  • [2] Hierarchy: ", Style::default().fg(Color::Cyan)),
                Span::raw("j/k navigate, 'f' filter instance/module, Enter open signals, Space add"),
            ]),
            Line::from(vec![
                Span::styled("  • '/' Search:    ", Style::default().fg(Color::Cyan)),
                Span::raw("fuzzy/regex search signals across the design"),
            ]),
            Line::from(vec![
                Span::styled("  • ':' Command:   ", Style::default().fg(Color::Cyan)),
                Span::raw("jump to time (1420ns) or value/condition (=0x8, rising, sig = 0x8)"),
            ]),
        ];
        f.render_widget(
            Paragraph::new(hint_lines).wrap(Wrap { trim: false }),
            inner,
        );
        return;
    }

    let name_w: usize = 13;
    let val_w: usize = 11;
    let gutter_w: usize = name_w + 1 + val_w + 2; // "name value │"
    let trace_w = (inner.width as usize).saturating_sub(gutter_w);
    if trace_w < 8 {
        return;
    }

    let view_start = state.view_start;
    let view_end = state.view_end.max(view_start + 1);
    let span_t = view_end.saturating_sub(view_start).max(1);
    let cursor_col = if state.cursor_time >= view_start && state.cursor_time <= view_end {
        let rel = state.cursor_time.saturating_sub(view_start) as u128;
        let c = (rel * (trace_w.saturating_sub(1)) as u128 / span_t as u128) as usize;
        Some(c.min(trace_w - 1))
    } else {
        None
    };

    if use_kitty {
        // Render crisp native-font left gutter via Ratatui; Kitty Graphics blits pixel waveforms
        // cleanly into `trace_rect` on the right (2 terminal rows per signal + 2-row time ruler).
        let rows_per_sig: u16 = 2;
        let max_sigs = ((inner.height.saturating_sub(2)) / rows_per_sig).max(1) as usize;
        let watched_clone = state.watched.clone();
        let start_sig = scroll_window(state.selected_signal_idx, watched_clone.len(), max_sigs);
        let cursor_t = state.cursor_time;
        let div_style = Style::default().fg(Color::DarkGray);

        let mut lines: Vec<Line> = Vec::with_capacity(inner.height as usize);
        lines.push(Line::from(vec![Span::styled(
            format!("{:<w$}│", "Signal / Value @ T", w = gutter_w - 1),
            Style::default().fg(Color::DarkGray),
        )]));
        lines.push(Line::from(vec![Span::styled(
            format!("{}┼", "─".repeat(gutter_w - 1)),
            Style::default().fg(Color::DarkGray),
        )]));

        for (idx, ws) in watched_clone.iter().enumerate().skip(start_sig).take(max_sigs) {
            let is_sel = idx == state.selected_signal_idx;
            let val_sample = state.wave.get_value_at(&ws.full_path, cursor_t, ws.radix).ok();
            let (val_display, changed_at_t, val_x, val_z) = match val_sample {
                Some(s) => {
                    let txt = state
                        .enum_label_for(&ws.full_path, &s.raw_bits)
                        .map(|l| l.to_string())
                        .unwrap_or(s.formatted);
                    (txt, s.changed_at_time, s.has_x, s.has_z)
                }
                None => ("?".to_string(), false, false, false),
            };
            let sel_mark = if is_sel { ">" } else { " " };
            let short_name = truncate_str(&ws.display_name, name_w - 1);
            let short_val = truncate_str(&val_display, val_w);
            let name_style = if is_sel {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else if ws.pinned_by_ai {
                Style::default().fg(Color::LightMagenta)
            } else {
                Style::default().fg(Color::White)
            };
            let val_style = if val_x {
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
            } else if val_z {
                Style::default()
                    .fg(Color::Magenta)
                    .add_modifier(Modifier::BOLD)
            } else if changed_at_t {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Cyan)
            };

            lines.push(Line::from(vec![
                Span::styled(
                    format!("{sel_mark}{short_name:<w$} ", w = name_w - 1),
                    name_style,
                ),
                Span::styled(format!("{short_val:>val_w$} "), val_style),
                Span::styled("│", div_style),
            ]));
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {:<w$} ", ws.radix.as_str(), w = gutter_w - 4),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled("│", div_style),
            ]));
        }

        f.render_widget(Paragraph::new(lines), inner);
        let trace_rect = Rect {
            x: inner.x + gutter_w as u16,
            y: inner.y,
            width: trace_w as u16,
            height: inner.height,
        };
        state.kitty_viewport = Some((trace_rect, start_sig, rows_per_sig));
        return;
    }

    let mut lines: Vec<Line> = Vec::new();

    // --- 2-row Time Ruler (row 1: non-overlapping timestamps, row 2: tick axis + markers + cursor) ---
    let tick_count = (trace_w / 14).clamp(2, 8);
    let mut label_chars = vec![' '; trace_w];
    let mut axis_cells: Vec<StyledCell> = vec![StyledCell::new('─', Color::DarkGray, None); trace_w];
    let mut tick_cols = Vec::new();

    for i in 0..=tick_count {
        let col = if i == tick_count {
            trace_w - 1
        } else {
            (i * (trace_w - 1)) / tick_count
        };
        tick_cols.push(col);
        let t = view_start + (span_t as u128 * col as u128 / (trace_w - 1).max(1) as u128) as u64;
        let lbl = state.wave.format_time(t);
        let start_pos = if i == 0 {
            0
        } else if i == tick_count {
            trace_w.saturating_sub(lbl.len())
        } else {
            col.saturating_sub(lbl.len() / 2)
                .min(trace_w.saturating_sub(lbl.len()))
        };
        // Avoid overlapping previous label
        let clear_range = start_pos..((start_pos + lbl.len()).min(trace_w));
        if clear_range.clone().all(|p| label_chars[p] == ' ') {
            put_str(&mut label_chars, start_pos, &lbl);
        }
        axis_cells[col].ch = if i == 0 || i == tick_count {
            '─'
        } else {
            '┼'
        };
        if i > 0 && i < tick_count {
            axis_cells[col].fg = Color::Cyan;
        }
    }

    for m in &state.markers {
        if m.time >= view_start && m.time <= view_end {
            let col = ((m.time - view_start) as u128 * (trace_w - 1) as u128 / span_t as u128)
                as usize;
            if col < trace_w {
                axis_cells[col] = StyledCell::new(
                    if m.by_ai { '◆' } else { '●' },
                    if m.by_ai { Color::Magenta } else { Color::Cyan },
                    None,
                );
            }
        }
    }
    if let Some(cc) = cursor_col {
        axis_cells[cc] = StyledCell::new('▼', Color::Yellow, None);
    }

    lines.push(Line::from(vec![
        Span::styled(
            format!("{:<w$}│", "Signal / Value @ T", w = gutter_w - 1),
            Style::default().fg(Color::DarkGray),
        ),
        Span::styled(
            label_chars.into_iter().collect::<String>(),
            Style::default().fg(Color::Cyan),
        ),
    ]));
    let mut axis_spans = vec![Span::styled(
        format!("{}┼", "─".repeat(gutter_w - 1)),
        Style::default().fg(Color::DarkGray),
    )];
    push_styled_cells(&axis_cells, &mut axis_spans);
    lines.push(Line::from(axis_spans));

    // --- Scrollable watched signal rows ---
    let watched_clone = state.watched.clone();
    let annotations_clone = state.annotations.clone();
    let max_lines = inner.height as usize;

    // Compute starting signal index using exact row heights so selected signal + its annotations always fit
    let sig_row_height = |ws: &crate::state::WatchedSignal| -> usize {
        let base = if state.wave_compact {
            1
        } else if ws.width <= 1 {
            3
        } else {
            4
        };
        let ann_cnt = annotations_clone
            .iter()
            .filter(|a| {
                a.time >= view_start
                    && a.time <= view_end
                    && a.signal.as_deref() == Some(ws.full_path.as_str())
            })
            .count();
        base + ann_cnt
    };

    let avail_rows = max_lines.saturating_sub(2);
    let mut start_sig = 0usize;
    if state.selected_signal_idx < watched_clone.len() {
        let mut needed = 0usize;
        let mut s = state.selected_signal_idx;
        needed += sig_row_height(&watched_clone[s]);
        while s > 0 {
            let h = sig_row_height(&watched_clone[s - 1]);
            if needed + h <= avail_rows {
                s -= 1;
                needed += h;
            } else {
                break;
            }
        }
        start_sig = s;
    }
    let cursor_t = state.cursor_time;

    for (idx, ws) in watched_clone.iter().enumerate().skip(start_sig) {
        if lines.len() >= max_lines {
            break;
        }
        let is_sel = idx == state.selected_signal_idx;

        let val_sample = state.wave.get_value_at(&ws.full_path, cursor_t, ws.radix).ok();
        let (val_display, changed_at_t, val_x, val_z) = match val_sample {
            Some(s) => {
                let txt = state
                    .enum_label_for(&ws.full_path, &s.raw_bits)
                    .map(|l| l.to_string())
                    .unwrap_or(s.formatted);
                (txt, s.changed_at_time, s.has_x, s.has_z)
            }
            None => ("?".to_string(), false, false, false),
        };

        let mut sample_spans = state
            .wave
            .sample_row(&ws.full_path, view_start, view_end, trace_w, ws.radix)
            .unwrap_or_default();
        for sp in &mut sample_spans {
            if let Some(lbl) = state.enum_label_for(&ws.full_path, &sp.raw_bits) {
                sp.formatted = lbl.to_string();
            }
        }

        let sel_mark = if is_sel { ">" } else { " " };
        let short_name = truncate_str(&ws.display_name, name_w - 1);
        let short_val = truncate_str(&val_display, val_w);

        let name_style = if is_sel {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else if ws.pinned_by_ai {
            Style::default().fg(Color::LightMagenta)
        } else {
            Style::default().fg(Color::White)
        };
        let val_style = if val_x {
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
        } else if val_z {
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD)
        } else if changed_at_t {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Cyan)
        };
        let div_style = Style::default().fg(Color::DarkGray);

        let header_gutter = vec![
            Span::styled(format!("{sel_mark}{short_name:<w$} ", w = name_w - 1), name_style),
            Span::styled(format!("{short_val:>val_w$} "), val_style),
            Span::styled("│", div_style),
        ];
        let blank_gutter = vec![
            Span::raw(" ".repeat(gutter_w - 1)),
            Span::styled("│", div_style),
        ];

        let sig_anns: Vec<_> = annotations_clone
            .iter()
            .filter(|a| {
                a.time >= view_start
                    && a.time <= view_end
                    && a.signal.as_deref() == Some(ws.full_path.as_str())
            })
            .collect();

        if state.wave_compact {
            let mut row_spans = header_gutter;
            if ws.width <= 1 {
                render_1bit_compact(&sample_spans, trace_w, cursor_col, &mut row_spans);
            } else {
                render_bus_compact(&sample_spans, trace_w, cursor_col, &mut row_spans);
            }
            lines.push(Line::from(row_spans));
        } else if ws.width <= 1 {
            // Crisp 2-row 1-bit waveform + subtle spacer
            let (top_cells, bot_cells) =
                build_1bit_crisp_rows(&sample_spans, trace_w, cursor_col, &tick_cols);
            let mut top_line = header_gutter;
            push_styled_cells(&top_cells, &mut top_line);
            lines.push(Line::from(top_line));

            if lines.len() < max_lines {
                let mut bot_line = blank_gutter.clone();
                push_styled_cells(&bot_cells, &mut bot_line);
                lines.push(Line::from(bot_line));
            }
        } else {
            // Crisp 3-row multi-bit bus envelope (top rail / centered value / bottom rail)
            let (top_cells, mid_cells, bot_cells) =
                build_bus_crisp_rows(&sample_spans, trace_w, cursor_col, &tick_cols);
            let mut top_line = blank_gutter.clone();
            push_styled_cells(&top_cells, &mut top_line);
            lines.push(Line::from(top_line));

            if lines.len() < max_lines {
                let mut mid_line = header_gutter;
                push_styled_cells(&mid_cells, &mut mid_line);
                lines.push(Line::from(mid_line));
            }
            if lines.len() < max_lines {
                let mut bot_line = blank_gutter;
                push_styled_cells(&bot_cells, &mut bot_line);
                lines.push(Line::from(bot_line));
            }
        }

        // Inline ghost annotations hug the signal right beneath its bottom rail
        for ann in &sig_anns {
            if lines.len() >= max_lines {
                break;
            }
            let ann_col = ((ann.time - view_start) as u128 * (trace_w - 1) as u128
                / span_t as u128) as usize;
            let text = format!(
                "↳ // [agy] @{}: {}",
                state.wave.format_time(ann.time),
                ann.note
            );
            let max_pad = trace_w.saturating_sub(text.chars().count() + 1);
            let pad = " ".repeat(ann_col.min(max_pad));
            lines.push(Line::from(vec![
                Span::raw(" ".repeat(gutter_w - 1)),
                Span::styled("│", div_style),
                Span::styled(
                    format!("{pad}{text}"),
                    Style::default()
                        .fg(Color::LightMagenta)
                        .add_modifier(Modifier::ITALIC),
                ),
            ]));
        }

        if !state.wave_compact && sig_anns.is_empty() && lines.len() < max_lines {
            lines.push(build_spacer_line(gutter_w, trace_w, cursor_col));
        }
    }

    // Global (signal-less) annotations in view
    for ann in annotations_clone
        .iter()
        .filter(|a| a.signal.is_none() && a.time >= view_start && a.time <= view_end)
    {
        if lines.len() >= max_lines {
            break;
        }
        lines.push(Line::from(vec![
            Span::raw(" ".repeat(gutter_w - 1)),
            Span::styled("│", Style::default().fg(Color::DarkGray)),
            Span::styled(
                format!(
                    " ↳ // [agy] @{}: {}",
                    state.wave.format_time(ann.time),
                    ann.note
                ),
                Style::default()
                    .fg(Color::LightMagenta)
                    .add_modifier(Modifier::ITALIC),
            ),
        ]));
    }

    f.render_widget(Paragraph::new(lines), inner);
}

#[derive(Clone, Copy)]
struct StyledCell {
    ch: char,
    fg: Color,
    bg: Option<Color>,
}

impl StyledCell {
    fn new(ch: char, fg: Color, bg: Option<Color>) -> Self {
        Self { ch, fg, bg }
    }
}

const CURSOR_BG: Color = Color::Rgb(56, 48, 22);
const GRID_FG: Color = Color::Rgb(42, 46, 54);

fn apply_grid_and_cursor(
    cells: &mut [StyledCell],
    tick_cols: &[usize],
    cursor_col: Option<usize>,
) {
    for &tc in tick_cols {
        if tc > 0 && tc + 1 < cells.len() && cells[tc].ch == ' ' {
            cells[tc].ch = '┆';
            cells[tc].fg = GRID_FG;
        }
    }
    if let Some(cc) = cursor_col
        && cc < cells.len()
    {
        cells[cc].bg = Some(CURSOR_BG);
        if cells[cc].ch == ' ' || cells[cc].ch == '┆' {
            cells[cc].ch = '│';
            cells[cc].fg = Color::Yellow;
        }
    }
}

fn build_spacer_line(gutter_w: usize, trace_w: usize, cursor_col: Option<usize>) -> Line<'static> {
    let mut cells = vec![StyledCell::new(' ', Color::DarkGray, None); trace_w];
    if let Some(cc) = cursor_col
        && cc < trace_w
    {
        cells[cc] = StyledCell::new('│', Color::Yellow, Some(CURSOR_BG));
    }
    let mut spans = vec![
        Span::raw(" ".repeat(gutter_w - 1)),
        Span::styled("│", Style::default().fg(Color::DarkGray)),
    ];
    push_styled_cells(&cells, &mut spans);
    Line::from(spans)
}

fn build_1bit_crisp_rows(
    spans: &[crate::wave::WaveSampleSpan],
    trace_w: usize,
    cursor_col: Option<usize>,
    tick_cols: &[usize],
) -> (Vec<StyledCell>, Vec<StyledCell>) {
    let mut top = vec![StyledCell::new(' ', Color::Green, None); trace_w];
    let mut bot = vec![StyledCell::new(' ', Color::Green, None); trace_w];
    let mut prev_level: Option<char> = None;

    for sp in spans {
        let lvl = sp
            .raw_bits
            .chars()
            .next()
            .unwrap_or('x')
            .to_ascii_lowercase();
        for c in sp.start_col..sp.end_col.min(trace_w) {
            if sp.has_x {
                top[c] = StyledCell::new('▒', Color::Red, None);
                bot[c] = StyledCell::new('▒', Color::Red, None);
            } else if sp.has_z {
                top[c] = StyledCell::new(' ', Color::Magenta, None);
                bot[c] = StyledCell::new('╌', Color::Magenta, None);
            } else if sp.multi_transition {
                top[c] = StyledCell::new('┃', Color::Yellow, None);
                bot[c] = StyledCell::new('┃', Color::Yellow, None);
            } else if c == sp.start_col && prev_level == Some('0') && lvl == '1' {
                top[c] = StyledCell::new('┌', Color::Green, None);
                bot[c] = StyledCell::new('┘', Color::Green, None);
            } else if c == sp.start_col && prev_level == Some('1') && lvl == '0' {
                top[c] = StyledCell::new('┐', Color::Green, None);
                bot[c] = StyledCell::new('└', Color::Green, None);
            } else if lvl == '1' {
                top[c] = StyledCell::new('─', Color::Green, None);
                bot[c] = StyledCell::new(' ', Color::Green, None);
            } else {
                top[c] = StyledCell::new(' ', Color::Green, None);
                bot[c] = StyledCell::new('─', Color::Green, None);
            }
        }
        prev_level = Some(lvl);
    }

    apply_grid_and_cursor(&mut top, tick_cols, cursor_col);
    apply_grid_and_cursor(&mut bot, tick_cols, cursor_col);
    (top, bot)
}

fn build_bus_crisp_rows(
    spans: &[crate::wave::WaveSampleSpan],
    trace_w: usize,
    cursor_col: Option<usize>,
    tick_cols: &[usize],
) -> (Vec<StyledCell>, Vec<StyledCell>, Vec<StyledCell>) {
    let mut top = vec![StyledCell::new('─', Color::Cyan, None); trace_w];
    let mut mid = vec![StyledCell::new(' ', Color::White, None); trace_w];
    let mut bot = vec![StyledCell::new('─', Color::Cyan, None); trace_w];

    for (idx, sp) in spans.iter().enumerate() {
        let color = if sp.has_x {
            Color::Red
        } else if sp.has_z {
            Color::Magenta
        } else if sp.multi_transition {
            Color::Yellow
        } else {
            Color::Cyan
        };
        let s = sp.start_col.min(trace_w);
        let e = sp.end_col.min(trace_w);
        let seg_len = e.saturating_sub(s);
        if seg_len == 0 {
            continue;
        }
        for c in s..e {
            if sp.multi_transition {
                top[c] = StyledCell::new('▓', Color::Yellow, None);
                mid[c] = StyledCell::new('▓', Color::Yellow, None);
                bot[c] = StyledCell::new('▓', Color::Yellow, None);
            } else {
                top[c] = StyledCell::new('─', color, None);
                mid[c] = StyledCell::new(if sp.has_x { '░' } else { ' ' }, color, None);
                bot[c] = StyledCell::new('─', color, None);
            }
        }
        if idx > 0 && s < trace_w {
            top[s] = StyledCell::new('┬', color, None);
            mid[s] = StyledCell::new('╳', color, None);
            bot[s] = StyledCell::new('┴', color, None);
        }

        // Center formatted value cleanly inside the middle row
        let inner_start = if idx > 0 { s + 1 } else { s };
        let inner_avail = e.saturating_sub(inner_start);
        if !sp.multi_transition && inner_avail >= 2 {
            let label = truncate_str(&sp.formatted, inner_avail.saturating_sub(1).max(1));
            let lbl_len = label.chars().count();
            let offset = inner_start + (inner_avail.saturating_sub(lbl_len)) / 2;
            let txt_fg = if sp.has_x {
                Color::LightRed
            } else if sp.has_z {
                Color::LightMagenta
            } else {
                Color::White
            };
            for (k, ch) in label.chars().enumerate() {
                if offset + k < e {
                    mid[offset + k] = StyledCell::new(ch, txt_fg, None);
                }
            }
        }
    }

    apply_grid_and_cursor(&mut top, tick_cols, cursor_col);
    apply_grid_and_cursor(&mut mid, tick_cols, cursor_col);
    apply_grid_and_cursor(&mut bot, tick_cols, cursor_col);
    (top, mid, bot)
}

fn render_1bit_compact(
    spans: &[crate::wave::WaveSampleSpan],
    trace_w: usize,
    cursor_col: Option<usize>,
    out: &mut Vec<Span<'static>>,
) {
    let mut cells = vec![StyledCell::new(' ', Color::DarkGray, None); trace_w];
    let mut prev_level: Option<char> = None;

    for sp in spans {
        let lvl = sp
            .raw_bits
            .chars()
            .next()
            .unwrap_or('x')
            .to_ascii_lowercase();
        for c in sp.start_col..sp.end_col.min(trace_w) {
            let (ch, col) = if sp.has_x {
                ('▒', Color::Red)
            } else if sp.has_z {
                ('┄', Color::Magenta)
            } else if sp.multi_transition {
                ('▓', Color::Yellow)
            } else if c == sp.start_col && prev_level == Some('0') && lvl == '1' {
                ('▛', Color::Green)
            } else if c == sp.start_col && prev_level == Some('1') && lvl == '0' {
                ('▜', Color::Green)
            } else if lvl == '1' {
                ('▀', Color::Green)
            } else {
                ('▁', Color::Green)
            };
            cells[c] = StyledCell::new(ch, col, None);
        }
        prev_level = Some(lvl);
    }

    if let Some(cc) = cursor_col
        && cc < trace_w
    {
        cells[cc].bg = Some(CURSOR_BG);
    }
    push_styled_cells(&cells, out);
}

fn render_bus_compact(
    spans: &[crate::wave::WaveSampleSpan],
    trace_w: usize,
    cursor_col: Option<usize>,
    out: &mut Vec<Span<'static>>,
) {
    let mut cells = vec![StyledCell::new('═', Color::Cyan, None); trace_w];

    for (idx, sp) in spans.iter().enumerate() {
        let color = if sp.has_x {
            Color::Red
        } else if sp.has_z {
            Color::Magenta
        } else if sp.multi_transition {
            Color::Yellow
        } else {
            Color::Cyan
        };
        let s = sp.start_col.min(trace_w);
        let e = sp.end_col.min(trace_w);
        let seg_len = e.saturating_sub(s);
        if seg_len == 0 {
            continue;
        }
        for cell in cells.iter_mut().take(e).skip(s) {
            *cell = StyledCell::new(if sp.multi_transition { '▓' } else { '═' }, color, None);
        }
        if idx > 0 && s < trace_w {
            cells[s] = StyledCell::new('╳', color, None);
        }
        if seg_len >= 4 {
            let inner_avail = seg_len.saturating_sub(2);
            let val_text = truncate_str(&sp.formatted, inner_avail);
            let start_txt = s + 1;
            if start_txt > s && start_txt - 1 < trace_w && idx > 0 {
                cells[s] = StyledCell::new('╡', color, None);
            }
            for (k, ch) in val_text.chars().enumerate() {
                if start_txt + k < e {
                    cells[start_txt + k] = StyledCell::new(ch, Color::White, None);
                }
            }
            let end_cap = start_txt + val_text.chars().count();
            if end_cap < e {
                cells[end_cap] = StyledCell::new('╞', color, None);
            }
        }
    }

    if let Some(cc) = cursor_col
        && cc < trace_w
    {
        cells[cc].bg = Some(CURSOR_BG);
    }
    push_styled_cells(&cells, out);
}

fn push_styled_cells(cells: &[StyledCell], out: &mut Vec<Span<'static>>) {
    if cells.is_empty() {
        return;
    }
    let mut cur_fg = cells[0].fg;
    let mut cur_bg = cells[0].bg;
    let mut buf = String::new();
    for cell in cells {
        if cell.fg != cur_fg || cell.bg != cur_bg {
            let mut st = Style::default().fg(cur_fg);
            if let Some(bg) = cur_bg {
                st = st.bg(bg);
            }
            out.push(Span::styled(buf, st));
            buf = String::new();
            cur_fg = cell.fg;
            cur_bg = cell.bg;
        }
        buf.push(cell.ch);
    }
    if !buf.is_empty() {
        let mut st = Style::default().fg(cur_fg);
        if let Some(bg) = cur_bg {
            st = st.bg(bg);
        }
        out.push(Span::styled(buf, st));
    }
}

fn draw_rtl_pane(f: &mut Frame, area: Rect, state: &mut AppState) {
    let focused = state.focus == FocusPanel::BottomPane;
    let ai_active = matches!(state.baton, ControlBaton::Ai { .. });
    let target = state.resolve_rtl_target_for_selected();

    let (title, lines) = match target {
        Some((path, center_line)) => {
            let rel = state.rtl.display_path(&path);
            if let Some(hl_lines) = state.rtl.highlighted_lines(&path) {
                let total_lines = hl_lines.len();
                let visible = area.height.saturating_sub(2) as usize;
                let half = visible / 2;
                let base_start = center_line.saturating_sub(1).saturating_sub(half) as isize;
                let max_start = total_lines.saturating_sub(visible) as isize;
                let clamped_start = (base_start + state.rtl_scroll_offset).clamp(0, max_start.max(0));
                // Keep scroll offset clamped so pressing k/j doesn't accumulate past EOF/BOF
                state.rtl_scroll_offset = clamped_start - base_start;
                let start_idx = clamped_start as usize;
                let end_idx = (start_idx + visible).min(total_lines);
                let title = format!(
                    " [6] [RTL Source: {rel}:{center_line}] ({}-{} / {}) | Sim Log ('o', J/K scroll) ",
                    start_idx + 1,
                    end_idx,
                    total_lines
                );

                let rendered: Vec<Line> = (start_idx..end_idx)
                    .map(|idx| {
                        let ln = idx + 1;
                        let is_target = ln == center_line;
                        let arrow = if is_target { "->" } else { "  " };
                        let mut spans = vec![Span::styled(
                            format!("{arrow}{ln:>4} "),
                            if is_target {
                                Style::default()
                                    .fg(Color::Yellow)
                                    .add_modifier(Modifier::BOLD)
                            } else {
                                Style::default().fg(Color::DarkGray)
                            },
                        )];
                        for seg in &hl_lines[idx] {
                            spans.push(Span::styled(
                                seg.text.clone(),
                                Style::default().fg(Color::Rgb(seg.fg.0, seg.fg.1, seg.fg.2)),
                            ));
                        }
                        Line::from(spans)
                    })
                    .collect();
                (title, rendered)
            } else {
                (
                    format!(" [6] [RTL Source: {rel}:{center_line}] | Sim Log ('o') "),
                    vec![Line::from("Unable to read RTL file")],
                )
            }
        }
        None => (
            " [6] [RTL Source] | Sim Log ('o') ".to_string(),
            vec![Line::from(Span::styled(
                if state.daidir.is_some() {
                    "Connected to Verdi KDB, but no RTL driver/source matched selected signal."
                } else if state.rtl.is_empty() {
                    "No RTL directory loaded. Pass --rtl-dir <path> or --daidir <daidir>."
                } else {
                    "No RTL driver match found for selected signal."
                },
                Style::default().fg(Color::DarkGray),
            ))],
        ),
    };

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(panel_border_style(focused, ai_active));
    f.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_simlog_pane(f: &mut Frame, area: Rect, state: &mut AppState) {
    let focused = state.focus == FocusPanel::BottomPane;
    let ai_active = matches!(state.baton, ControlBaton::Ai { .. });
    let all_lines = state.simlog.lines();
    if all_lines.is_empty() {
        let block = Block::default()
            .title(" [6] RTL Source | [Sim Log] ('o') ")
            .borders(Borders::ALL)
            .border_style(panel_border_style(focused, ai_active));
        f.render_widget(
            Paragraph::new("No simulation log loaded. Pass --log <path> to enable.")
                .style(Style::default().fg(Color::DarkGray))
                .block(block),
            area,
        );
        return;
    }

    let visible = area.height.saturating_sub(2) as usize;
    let center = all_lines
        .iter()
        .enumerate()
        .filter_map(|(i, e)| e.timestamp.map(|t| (i, t.abs_diff(state.cursor_time))))
        .min_by_key(|(_, d)| *d)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let base_start = center.saturating_sub(visible / 2) as isize;
    let max_start = all_lines.len().saturating_sub(visible) as isize;
    let clamped_start = (base_start + state.simlog_scroll_offset).clamp(0, max_start.max(0));
    state.simlog_scroll_offset = clamped_start - base_start;
    let start_idx = clamped_start as usize;
    let end_idx = (start_idx + visible).min(all_lines.len());

    let title = format!(
        " [6] RTL Source | [Sim Log @ {}] ({}-{} / {}) ('o', J/K scroll) ",
        state.wave.format_time(state.cursor_time),
        start_idx + 1,
        end_idx,
        all_lines.len()
    );
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(panel_border_style(focused, ai_active));

    let lines: Vec<Line> = all_lines[start_idx..end_idx]
        .iter()
        .map(|entry| {
            let color = match entry.severity {
                LogSeverity::Fatal | LogSeverity::Error => Color::Red,
                LogSeverity::Warning => Color::Yellow,
                LogSeverity::Info => Color::Gray,
            };
            Line::from(vec![
                Span::styled(
                    format!("{:>5} ", entry.line_no),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(&entry.text, Style::default().fg(color)),
            ])
        })
        .collect();
    f.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_footer(f: &mut Frame, area: Rect, state: &AppState) {
    let (baton_text, baton_style) = match &state.baton {
        ControlBaton::User => (
            " BATON: USER ".to_string(),
            Style::default()
                .fg(Color::Black)
                .bg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ),
        ControlBaton::Ai { tool } => (
            format!(" BATON: AI (agy: {tool}) "),
            Style::default()
                .fg(Color::White)
                .bg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ),
    };

    let left_text = if let Some(ref msg) = state.status_message {
        format!(" {msg}  |  [?]help [q]quit")
    } else {
        " [1-5]panel [h/l]time [H/L]edge [z/Z]zoom [r]adix [m]ark [F]ollow [o]pane [/]find [:]cmd [?]help".to_string()
    };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Min(10),
            Constraint::Length(baton_text.len() as u16 + 1),
        ])
        .split(area);

    f.render_widget(
        Paragraph::new(left_text).style(Style::default().fg(Color::Gray).bg(Color::Rgb(24, 24, 30))),
        cols[0],
    );
    f.render_widget(Paragraph::new(baton_text).style(baton_style), cols[1]);
}

fn scroll_window(selected: usize, total: usize, max_rows: usize) -> usize {
    if total <= max_rows || max_rows == 0 {
        return 0;
    }
    if selected < max_rows / 2 {
        0
    } else if selected + max_rows / 2 >= total {
        total - max_rows
    } else {
        selected - max_rows / 2
    }
}

fn put_str(buf: &mut [char], pos: usize, s: &str) {
    for (i, ch) in s.chars().enumerate() {
        if pos + i < buf.len() {
            buf[pos + i] = ch;
        }
    }
}

fn truncate_str(s: &str, max_len: usize) -> String {
    if s.chars().count() <= max_len {
        s.to_string()
    } else if max_len > 1 {
        let mut out: String = s.chars().take(max_len - 1).collect();
        out.push('…');
        out
    } else {
        s.chars().take(max_len).collect()
    }
}
