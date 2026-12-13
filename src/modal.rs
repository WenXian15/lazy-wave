use crate::state::{AppState, ModalState};
use crate::wave::parse_timestamp_str;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap},
};

pub fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(v[1])[1]
}

pub fn render_modal(f: &mut Frame, state: &AppState) {
    match &state.modal {
        ModalState::None => {}
        ModalState::SignalSearch {
            query,
            results,
            selected,
        } => {
            let area = centered_rect(65, 65, f.area());
            f.render_widget(Clear, area);
            let block = Block::default()
                .title(" Signal Search (Enter/Space: Add, Esc: Close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan));
            let inner = block.inner(area);
            f.render_widget(block, area);

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(3), Constraint::Min(3)])
                .split(inner);

            let input = Paragraph::new(format!("/ {query}_"))
                .style(Style::default().fg(Color::Yellow))
                .block(Block::default().borders(Borders::ALL).title(" Pattern "));
            f.render_widget(input, chunks[0]);

            let items: Vec<ListItem> = results
                .iter()
                .enumerate()
                .map(|(i, sig)| {
                    let prefix = if i == *selected { "> " } else { "  " };
                    let style = if i == *selected {
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Cyan)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::White)
                    };
                    ListItem::new(format!("{prefix}{} ({}b)", sig.full_path, sig.width))
                        .style(style)
                })
                .collect();
            let list = List::new(items).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" Matches ({}) ", results.len())),
            );
            f.render_widget(list, chunks[1]);
        }
        ModalState::ScopeFilter { query, mode } => {
            let area = centered_rect(65, 60, f.area());
            f.render_widget(Clear, area);
            let block = Block::default()
                .title(format!(
                    " Filter Hierarchy [Mode: {}] (Tab: Mode, Enter: Apply, Esc: Close) ",
                    mode.label()
                ))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow));
            let inner = block.inner(area);
            f.render_widget(block, area);

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(3), Constraint::Min(3)])
                .split(inner);

            let input = Paragraph::new(format!("filter [{}]: {query}_", mode.label()))
                .style(Style::default().fg(Color::Yellow))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Regex / Substring (!pat excludes, empty clears) "),
                );
            f.render_widget(input, chunks[0]);

            // Live preview of matching scopes
            let raw_pat = query.trim();
            let (negate, pat) = match raw_pat.strip_prefix('!') {
                Some(rest) if !rest.trim().is_empty() => (true, rest.trim()),
                _ => (false, raw_pat),
            };
            let re = if pat.is_empty() {
                None
            } else {
                regex::Regex::new(&format!("(?i){pat}")).ok()
            };
            let pat_lower = pat.to_ascii_lowercase();
            let matches_str = |s: &str| -> bool {
                if pat.is_empty() {
                    true
                } else if let Some(ref r) = re {
                    r.is_match(s)
                } else {
                    s.to_ascii_lowercase().contains(&pat_lower)
                }
            };
            let preview: Vec<ListItem> = state
                .scopes
                .iter()
                .filter(|s| {
                    if state.hide_uvm_scopes && crate::state::is_uvm_clutter_name(&s.name) {
                        return false;
                    }
                    let mod_name = state.scope_module_name(&s.full_path).unwrap_or("");
                    let hit = match mode {
                        crate::state::ScopeFilterMode::All => {
                            matches_str(&s.full_path) || matches_str(mod_name)
                        }
                        crate::state::ScopeFilterMode::Instance => {
                            matches_str(&s.full_path) || matches_str(&s.name)
                        }
                        crate::state::ScopeFilterMode::Module => {
                            if pat.is_empty() {
                                !mod_name.is_empty()
                            } else {
                                !mod_name.is_empty() && matches_str(mod_name)
                            }
                        }
                    };
                    if pat.is_empty() { hit } else { hit != negate }
                })
                .take(40)
                .map(|s| {
                    let mod_suffix = state
                        .scope_module_name(&s.full_path)
                        .map(|m| format!(" : {m}"))
                        .unwrap_or_default();
                    ListItem::new(format!("{}{mod_suffix} ({} sig)", s.full_path, s.signal_count))
                })
                .collect();

            let list = List::new(preview).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" Matching Scopes (of {}) ", state.scopes.len())),
            );
            f.render_widget(list, chunks[1]);
        }
        ModalState::CommandPrompt { input, error } => {
            let area = centered_rect(66, 30, f.area());
            f.render_widget(Clear, area);
            let sel_hint = state
                .selected_signal()
                .map(|s| format!(" [selected: {}]", s.display_name))
                .unwrap_or_default();
            let block = Block::default()
                .title(format!(" Command / Match{sel_hint} "))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow));
            let inner = block.inner(area);
            f.render_widget(block, area);

            let mut lines = vec![
                Line::from(vec![
                    Span::styled(": ", Style::default().fg(Color::Yellow)),
                    Span::styled(format!("{input}_"), Style::default().fg(Color::White)),
                ]),
                Line::from(Span::styled(
                    "Time: 1420ns | Selected sig: =0x8, 4'h8, rising, falling, x, z",
                    Style::default().fg(Color::DarkGray),
                )),
                Line::from(Span::styled(
                    "Expr: wr_ptr = 0x8 | wr_ptr[3:0] == 4'h8 | awvalid && !awready  (n/N steps)",
                    Style::default().fg(Color::DarkGray),
                )),
            ];
            if let Some(err) = error {
                lines.push(Line::from(Span::styled(
                    format!("Error: {err}"),
                    Style::default().fg(Color::Red),
                )));
            }
            let p = Paragraph::new(lines).wrap(Wrap { trim: false });
            f.render_widget(p, inner);
        }
        ModalState::MarkerPrompt { input } => {
            let area = centered_rect(50, 22, f.area());
            f.render_widget(Clear, area);
            let t_str = state.wave.format_time(state.cursor_time);
            let block = Block::default()
                .title(format!(" Add Marker @ {t_str} "))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan));
            let inner = block.inner(area);
            f.render_widget(block, area);

            let lines = vec![
                Line::from(vec![
                    Span::styled("Label: ", Style::default().fg(Color::Cyan)),
                    Span::styled(format!("{input}_"), Style::default().fg(Color::White)),
                ]),
                Line::from(Span::styled(
                    "Press Enter to save marker, Esc to cancel",
                    Style::default().fg(Color::DarkGray),
                )),
            ];
            f.render_widget(Paragraph::new(lines), inner);
        }
        ModalState::Help => {
            let area = centered_rect(72, 78, f.area());
            f.render_widget(Clear, area);
            let block = Block::default()
                .title(" lazy-wave Keybindings (Esc or ? to close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Green));
            let inner = block.inner(area);
            f.render_widget(block, area);

            let help_rows = [
                ("0, 1-6 / Tab", "Focus Waveform [0], sidebar [1]-[5], or RTL/Log [6] / cycle"),
                ("[ / ]", "Switch sub-tabs inside active sidebar panel"),
                ("j / k / Up / Down", "Move selection in active panel or waveform"),
                ("h / l / Left / Right", "Scrub cursor T backward / forward in time"),
                ("H / L", "Jump cursor T to previous / next transition of selected signal"),
                ("z / Z", "Zoom waveform in / out around cursor T"),
                ("r", "Cycle display radix (hex / bin / dec / signed / ascii)"),
                ("m", "Drop a named time marker at current cursor T"),
                ("Space / d", "Pin/add signal from scope or delete signal/marker"),
                ("Enter", "Open scope signals, jump to marker/log error, or focus [0]"),
                ("o", "Cycle bottom sub-pane (RTL Source / Sim Log / Hidden)"),
                ("J / K / PgUp / PgDn", "Scroll bottom [6] RTL Source / Sim Log (Home re-centers)"),
                ("v", "Toggle Unicode style (Crisp multi-row / Compact 1-row)"),
                ("g", "Toggle Ghostty / Kitty pixel graphics waveform renderer"),
                ("+ / _", "Expand / shrink focused pane (Normal / Half / Fullscreen)"),
                ("F", "Toggle Follow-AI live viewport tracking"),
                ("Esc", "Cancel active AI query and reclaim BATON: USER"),
                ("/", "Fuzzy/regex search signals across hierarchy"),
                ("f / c / u", "[2] Filter scopes (!pat excludes) / clear / toggle hide UVM+pkg"),
                ("Space / ← / →", "[2] Expand/collapse hierarchy tree or open/exit scope signals"),
                (":", "Jump to timestamp (e.g. 1420ns) or value/condition (e.g. wr_ptr == 0x8)"),
                ("n / N", "Jump to next / previous match of last ':' value/condition search"),
                ("?", "Toggle this help cheatsheet"),
                ("q", "Quit lazy-wave cleanly"),
            ];
            let lines: Vec<Line> = help_rows
                .iter()
                .map(|(k, desc)| {
                    Line::from(vec![
                        Span::styled(
                            format!("{k:<22}"),
                            Style::default()
                                .fg(Color::Yellow)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::raw(*desc),
                    ])
                })
                .collect();
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        }
        ModalState::Approval { command, args } => {
            let area = centered_rect(64, 30, f.area());
            f.render_widget(Clear, area);
            let block = Block::default()
                .title(" [!] AI Requested Simulation Rerun — Approval Required ")
                .borders(Borders::ALL)
                .border_style(
                    Style::default()
                        .fg(Color::Magenta)
                        .add_modifier(Modifier::BOLD),
                );
            let inner = block.inner(area);
            f.render_widget(block, area);

            let full_cmd = match args {
                Some(a) if !a.trim().is_empty() => format!("{command} {a}"),
                _ => command.clone(),
            };
            let lines = vec![
                Line::from(Span::styled(
                    "agy requested running external command:",
                    Style::default().fg(Color::Yellow),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    format!("  $ {full_cmd}"),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(vec![
                    Span::styled(
                        "[y] Approve & Run",
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw("    "),
                    Span::styled(
                        "[n / Esc] Deny",
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    ),
                ]),
            ];
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        }
    }
}

/// Returns true if the key event was consumed by an open modal.
pub fn handle_modal_key(state: &mut AppState, key: KeyEvent) -> bool {
    if matches!(state.modal, ModalState::None) {
        return false;
    }

    let modal = std::mem::replace(&mut state.modal, ModalState::None);
    match modal {
        ModalState::None => return false,
        ModalState::Help => match key.code {
            KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') | KeyCode::Enter => {
                state.modal = ModalState::None;
            }
            _ => {
                state.modal = ModalState::Help;
            }
        },
        ModalState::Approval { command, args } => match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                if let Some(pending) = state.pending_approval.take() {
                    let _ = pending.responder.send(true);
                }
                state.status_message = Some(format!("Approved rerun: {command}"));
                state.modal = ModalState::None;
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                if let Some(pending) = state.pending_approval.take() {
                    let _ = pending.responder.send(false);
                }
                state.status_message = Some("Denied simulation rerun request".to_string());
                state.modal = ModalState::None;
            }
            _ => {
                state.modal = ModalState::Approval { command, args };
            }
        },
        ModalState::MarkerPrompt { mut input } => match key.code {
            KeyCode::Esc => {
                state.modal = ModalState::None;
            }
            KeyCode::Enter => {
                let label = if input.trim().is_empty() {
                    format!("M@{}", state.wave.format_time(state.cursor_time))
                } else {
                    input.trim().to_string()
                };
                state.add_marker(state.cursor_time, label.clone(), false);
                state.status_message = Some(format!("Added marker '{label}'"));
                state.modal = ModalState::None;
            }
            KeyCode::Backspace => {
                input.pop();
                state.modal = ModalState::MarkerPrompt { input };
            }
            KeyCode::Char(c) => {
                input.push(c);
                state.modal = ModalState::MarkerPrompt { input };
            }
            _ => {
                state.modal = ModalState::MarkerPrompt { input };
            }
        },
        ModalState::ScopeFilter { mut query, mut mode } => match key.code {
            KeyCode::Esc => {
                state.modal = ModalState::None;
            }
            KeyCode::Tab => {
                mode = mode.next();
                state.modal = ModalState::ScopeFilter { query, mode };
            }
            KeyCode::Backspace => {
                query.pop();
                state.modal = ModalState::ScopeFilter { query, mode };
            }
            KeyCode::Char(c) => {
                query.push(c);
                state.modal = ModalState::ScopeFilter { query, mode };
            }
            KeyCode::Enter => {
                let q = query.trim().to_string();
                state.set_scope_filter(q.clone(), mode);
                let cnt = state.visible_scope_count();
                state.status_message = if q.is_empty() {
                    Some("Cleared hierarchy filter".to_string())
                } else {
                    Some(format!(
                        "Hierarchy filter [{}]: '{q}' ({cnt} scope(s))",
                        mode.label()
                    ))
                };
                state.modal = ModalState::None;
            }
            _ => {
                state.modal = ModalState::ScopeFilter { query, mode };
            }
        },
        ModalState::CommandPrompt { mut input, .. } => match key.code {
            KeyCode::Esc => {
                state.modal = ModalState::None;
            }
            KeyCode::Backspace => {
                input.pop();
                state.modal = ModalState::CommandPrompt { input, error: None };
            }
            KeyCode::Char(c) => {
                input.push(c);
                state.modal = ModalState::CommandPrompt { input, error: None };
            }
            KeyCode::Enter => {
                let cmd = input.trim().to_string();
                if cmd.is_empty() {
                    state.modal = ModalState::None;
                } else if let Some(t) = parse_timestamp_str(&cmd, state.wave.time_unit_suffix()) {
                    state.jump_time(t, None);
                    state.status_message = Some(format!("Jumped to T={}", state.wave.format_time(t)));
                    state.modal = ModalState::None;
                } else {
                    match state.execute_value_or_condition_search(&cmd, 500) {
                        Ok(outcome) => {
                            state.status_message = Some(outcome.status_line);
                            state.modal = ModalState::None;
                        }
                        Err(e) => {
                            state.modal = ModalState::CommandPrompt {
                                input,
                                error: Some(e.to_string()),
                            };
                        }
                    }
                }
            }
            _ => {
                state.modal = ModalState::CommandPrompt { input, error: None };
            }
        },
        ModalState::SignalSearch {
            mut query,
            mut results,
            mut selected,
        } => match key.code {
            KeyCode::Esc => {
                state.modal = ModalState::None;
            }
            KeyCode::Down => {
                if !results.is_empty() {
                    selected = (selected + 1).min(results.len() - 1);
                }
                state.modal = ModalState::SignalSearch {
                    query,
                    results,
                    selected,
                };
            }
            KeyCode::Up => {
                selected = selected.saturating_sub(1);
                state.modal = ModalState::SignalSearch {
                    query,
                    results,
                    selected,
                };
            }
            KeyCode::Enter | KeyCode::Char(' ') if key.code == KeyCode::Enter || query.is_empty() =>
            {
                if let Some(sig) = results.get(selected).cloned() {
                    match state.add_watched_signal(&sig.full_path, None, false) {
                        Ok(_) => {
                            state.status_message = Some(format!("Added {}", sig.full_path));
                        }
                        Err(e) => {
                            state.status_message = Some(format!("Failed to add signal: {e}"));
                        }
                    }
                }
                state.modal = ModalState::None;
            }
            KeyCode::Backspace => {
                query.pop();
                results = state.wave.search_signals(&query, None, 50);
                selected = 0;
                state.modal = ModalState::SignalSearch {
                    query,
                    results,
                    selected,
                };
            }
            KeyCode::Char(c) => {
                query.push(c);
                results = state.wave.search_signals(&query, None, 50);
                selected = 0;
                state.modal = ModalState::SignalSearch {
                    query,
                    results,
                    selected,
                };
            }
            _ => {
                state.modal = ModalState::SignalSearch {
                    query,
                    results,
                    selected,
                };
            }
        },
    }
    true
}
