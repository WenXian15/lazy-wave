use anyhow::{Context, Result};
use clap::Parser;
use crossterm::{
    event::{Event, EventStream, KeyCode, KeyEvent, KeyModifiers},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use futures::StreamExt;
use lazy_wave::{
    mcp::build_mcp_router,
    modal::handle_modal_key,
    npi::NpiClient,
    rtl::RtlIndex,
    simlog::SimLog,
    state::{AppState, FocusPanel, ModalState},
    ui,
    wave::{TransitionDir, WaveEngine},
};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Parser)]
#[command(
    name = "lazy-wave",
    version,
    about = "lazygit-style TUI RTL/DV waveform debugger with embedded MCP server for live human-AI co-debugging"
)]
struct Cli {
    /// Path to waveform dump (.vcd, .fst, .ghw, or .fsdb)
    waveform: PathBuf,

    /// Optional path to `lazy-wave-fsdb-bridge` binary for native Synopsys FSDB reading
    #[arg(long)]
    fsdb_bridge: Option<PathBuf>,

    /// Optional RTL source directory (.sv / .v) for syntax-highlighted source & driver lookup
    #[arg(long)]
    rtl_dir: Option<PathBuf>,

    /// Optional Synopsys Verdi compiled design database (simv.daidir / KDB) via live pynpi bridge
    #[arg(long)]
    daidir: Option<PathBuf>,

    /// Optional path to Verdi NPI bridge script/binary (defaults to npi-bridge/lazy_wave_npi_bridge.py)
    #[arg(long)]
    npi_bridge: Option<PathBuf>,

    /// Release the Verdi NPI license automatically after N idle seconds (0 disables auto-release)
    #[arg(long, default_value_t = 600)]
    npi_idle_secs: u64,

    /// Optional simulation / UVM log file for timestamped error navigation
    #[arg(long)]
    log: Option<PathBuf>,

    /// Address for the embedded Streamable HTTP MCP server (served at /mcp)
    #[arg(long, default_value = "127.0.0.1:8081")]
    mcp_addr: String,

    /// Optional shell command enabled for human-gated AI `sim_rerun` tool
    #[arg(long)]
    rerun_cmd: Option<String>,

    /// Run only the embedded MCP server without launching the interactive TUI
    #[arg(long)]
    headless: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    let wave = WaveEngine::open_with_bridge(&cli.waveform, cli.fsdb_bridge.as_deref())
        .with_context(|| format!("failed to open waveform {}", cli.waveform.display()))?;
    let rtl = match &cli.rtl_dir {
        Some(dir) => RtlIndex::load_dir(dir),
        None => RtlIndex::empty(),
    };
    let simlog = match &cli.log {
        Some(path) => SimLog::load_file(path)?,
        None => SimLog::empty(),
    };

    let mut app_state = AppState::new(
        wave,
        rtl,
        simlog,
        cli.waveform.clone(),
        cli.rtl_dir.clone(),
        cli.log.clone(),
        cli.mcp_addr.clone(),
        cli.rerun_cmd.clone(),
    );
    if let Some(ref daidir) = cli.daidir {
        let npi = NpiClient::connect(daidir, cli.npi_bridge.as_deref(), cli.npi_idle_secs)
            .with_context(|| format!("failed to connect Verdi NPI to {}", daidir.display()))?;
        app_state.attach_npi(npi);
    }
    let state = Arc::new(RwLock::new(app_state));

    let shutdown = CancellationToken::new();
    let mcp_router = build_mcp_router(state.clone(), shutdown.clone());
    let listener = tokio::net::TcpListener::bind(&cli.mcp_addr)
        .await
        .with_context(|| format!("failed to bind MCP server on {}", cli.mcp_addr))?;

    let mcp_shutdown = shutdown.clone();
    let mcp_task = tokio::spawn(async move {
        let _ = axum::serve(listener, mcp_router)
            .with_graceful_shutdown(async move {
                mcp_shutdown.cancelled().await;
            })
            .await;
    });

    if cli.headless {
        eprintln!(
            "lazy-wave headless server listening:\n  Web Canvas: http://{}/\n  MCP Server: http://{}/mcp\n(Ctrl-C to exit)",
            cli.mcp_addr, cli.mcp_addr
        );
        let _ = tokio::signal::ctrl_c().await;
        shutdown.cancel();
        let _ = mcp_task.await;
        return Ok(());
    }

    install_panic_hook();
    let tui_res = run_tui(state.clone(), shutdown.clone()).await;
    shutdown.cancel();
    let _ = mcp_task.await;
    tui_res
}

fn install_panic_hook() {
    let orig = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
        orig(info);
    }));
}

async fn run_tui(state: Arc<RwLock<AppState>>, shutdown: CancellationToken) -> Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(33));

    let res = loop {
        {
            let mut st = state.write().await;
            if let Err(e) = terminal.draw(|f| ui::draw(f, &mut st)) {
                break Err(e.into());
            }
            if st.should_quit {
                break Ok(());
            }
        }

        tokio::select! {
            _ = tick.tick() => {
                let mut st = state.write().await;
                st.check_npi_idle();
            }
            _ = shutdown.cancelled() => {
                break Ok(());
            }
            maybe_ev = events.next() => {
                match maybe_ev {
                    Some(Ok(Event::Key(key))) => {
                        let mut st = state.write().await;
                        handle_key(&mut st, key);
                    }
                    Some(Ok(Event::Resize(_, _))) => {}
                    Some(Err(e)) => break Err(e.into()),
                    None => break Ok(()),
                    _ => {}
                }
            }
        }
    };

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    res
}

fn handle_key(state: &mut AppState, key: KeyEvent) {
    // Ctrl-C always quits cleanly
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        state.should_quit = true;
        return;
    }

    // Active modal captures all keys
    if handle_modal_key(state, key) {
        return;
    }

    // Clear transient status message on next user action
    state.status_message = None;

    match key.code {
        KeyCode::Char('q') => {
            state.should_quit = true;
        }
        KeyCode::Char('?') => {
            state.modal = ModalState::Help;
        }
        KeyCode::Esc => {
            state.reclaim_user_baton();
        }
        KeyCode::Char('F') => {
            state.follow_ai = !state.follow_ai;
            state.bump_revision();
            state.status_message = Some(format!(
                "Follow-AI: {}",
                if state.follow_ai { "ON" } else { "OFF" }
            ));
        }
        KeyCode::Char('o') => {
            state.bottom_pane = state.bottom_pane.cycle();
        }
        KeyCode::Char('v') => {
            state.wave_compact = !state.wave_compact;
            state.status_message = Some(format!(
                "Waveform view: {}",
                if state.wave_compact { "Compact (1-row)" } else { "Crisp (multi-row)" }
            ));
        }
        KeyCode::Char('+') => {
            state.expansion = state.expansion.expand();
        }
        KeyCode::Char('_') => {
            state.expansion = state.expansion.shrink();
        }
        KeyCode::Tab => {
            state.focus = state.focus.next();
        }
        KeyCode::Char(d @ ('0' | '1' | '2' | '3' | '4' | '5')) => {
            if let Some(p) = FocusPanel::from_digit(d) {
                state.focus = p;
            }
        }
        KeyCode::Char('[') => switch_subtab(state, false),
        KeyCode::Char(']') => switch_subtab(state, true),
        KeyCode::Char('h') | KeyCode::Left => state.scrub_time(-1),
        KeyCode::Char('l') | KeyCode::Right => state.scrub_time(1),
        KeyCode::Char('H') => jump_edge(state, TransitionDir::Prev),
        KeyCode::Char('L') => jump_edge(state, TransitionDir::Next),
        KeyCode::Char('z') => state.zoom(true),
        KeyCode::Char('Z') => state.zoom(false),
        KeyCode::Char('r') => {
            if let Some(sig) = state.watched.get_mut(state.selected_signal_idx) {
                sig.radix = sig.radix.next();
                let msg = format!("{}: radix -> {}", sig.display_name, sig.radix.as_str());
                state.bump_revision();
                state.status_message = Some(msg);
            }
        }
        KeyCode::Char('m') => {
            state.modal = ModalState::MarkerPrompt {
                input: String::new(),
            };
        }
        KeyCode::Char('/') => {
            let results = state.wave.search_signals("", None, 50);
            state.modal = ModalState::SignalSearch {
                query: String::new(),
                results,
                selected: 0,
            };
        }
        KeyCode::Char(':') => {
            state.modal = ModalState::CommandPrompt {
                input: String::new(),
                error: None,
            };
        }
        KeyCode::Char('j') | KeyCode::Down => move_selection(state, 1),
        KeyCode::Char('k') | KeyCode::Up => move_selection(state, -1),
        KeyCode::Enter => handle_enter(state),
        KeyCode::Char(' ') => handle_space(state),
        KeyCode::Char('d') => handle_delete(state),
        _ => {}
    }
}

fn switch_subtab(state: &mut AppState, forward: bool) {
    let cycle = |cur: usize, len: usize| -> usize {
        if forward {
            (cur + 1) % len
        } else {
            (cur + len - 1) % len
        }
    };
    match state.focus {
        FocusPanel::Hierarchy => {
            state.hierarchy_tab = cycle(state.hierarchy_tab, 3);
            if state.hierarchy_tab == 1 {
                state.refresh_scope_signals();
            }
        }
        FocusPanel::Signals => state.signals_tab = cycle(state.signals_tab, 2),
        FocusPanel::Markers => state.markers_tab = cycle(state.markers_tab, 2),
        FocusPanel::AiCopilot => state.ai_tab = cycle(state.ai_tab, 3),
        _ => {}
    }
}

fn move_selection(state: &mut AppState, delta: isize) {
    let step = |idx: &mut usize, len: usize| {
        if len == 0 {
            *idx = 0;
        } else {
            let next = (*idx as isize + delta).clamp(0, len as isize - 1);
            *idx = next as usize;
        }
    };

    match state.focus {
        FocusPanel::Signals | FocusPanel::Waveform => {
            let len = state.watched.len();
            step(&mut state.selected_signal_idx, len);
            state.rtl_focus = None;
            state.bump_revision();
        }
        FocusPanel::Hierarchy => match state.hierarchy_tab {
            0 => {
                let len = state.scopes.len();
                step(&mut state.selected_scope_idx, len);
                state.refresh_scope_signals();
            }
            1 => {
                let len = state.scope_signals.len();
                step(&mut state.selected_scope_sig_idx, len);
            }
            _ => {
                let len = state.simlog.errors().len();
                step(&mut state.selected_log_err_idx, len);
            }
        },
        FocusPanel::Markers => match state.markers_tab {
            0 => {
                let len = state.markers.len();
                step(&mut state.selected_marker_idx, len);
            }
            _ => {
                let len = state.triggers.len();
                step(&mut state.selected_trigger_idx, len);
            }
        },
        FocusPanel::AiCopilot => match state.ai_tab {
            0 => {
                let len = state.agent_feed.len();
                step(&mut state.selected_feed_idx, len);
            }
            1 => {
                let len = state.hypotheses.len();
                step(&mut state.selected_hypothesis_idx, len);
            }
            _ => {}
        },
        FocusPanel::Session => {}
    }
}

fn jump_edge(state: &mut AppState, dir: TransitionDir) {
    let Some(sig) = state.selected_signal().cloned() else {
        return;
    };
    match state
        .wave
        .find_transition(&sig.full_path, state.cursor_time, dir, None)
    {
        Ok(Some(m)) => {
            state.jump_time(m.time, None);
            state.status_message = Some(format!(
                "{} -> {} @ {}",
                sig.display_name,
                m.value,
                state.wave.format_time(m.time)
            ));
        }
        Ok(None) => {
            state.status_message = Some(format!("No further transition for {}", sig.display_name));
        }
        Err(e) => {
            state.status_message = Some(format!("Edge jump error: {e}"));
        }
    }
}

fn handle_enter(state: &mut AppState) {
    match state.focus {
        FocusPanel::Hierarchy => match state.hierarchy_tab {
            0 => {
                state.refresh_scope_signals();
                state.hierarchy_tab = 1;
            }
            1 => handle_space(state),
            _ => {
                if let Some(err) = state.simlog.errors().get(state.selected_log_err_idx)
                    && let Some(t) = err.timestamp
                {
                    state.jump_time(t, None);
                    state.status_message = Some(format!("Jumped to log error @ {}", state.wave.format_time(t)));
                }
            }
        },
        FocusPanel::Markers => match state.markers_tab {
            0 => {
                if let Some(m) = state.markers.get(state.selected_marker_idx).cloned() {
                    state.jump_time(m.time, None);
                    state.status_message = Some(format!("Jumped to marker '{}'", m.label));
                }
            }
            _ => {
                if let Some(tr) = state.triggers.get(state.selected_trigger_idx).cloned()
                    && let Some(&(t, _)) = tr.matches.first()
                {
                    state.jump_time(t, None);
                    state.status_message = Some(format!("Jumped to trigger match @ {}", state.wave.format_time(t)));
                }
            }
        },
        FocusPanel::Signals => {
            state.focus = FocusPanel::Waveform;
        }
        _ => {}
    }
}

fn handle_space(state: &mut AppState) {
    match state.focus {
        FocusPanel::Hierarchy if state.hierarchy_tab == 1 => {
            if let Some(sig) = state.scope_signals.get(state.selected_scope_sig_idx).cloned() {
                match state.add_watched_signal(&sig.full_path, None, false) {
                    Ok(_) => {
                        state.status_message = Some(format!("Added {} to watchlist", sig.display_name));
                    }
                    Err(e) => {
                        state.status_message = Some(format!("Add failed: {e}"));
                    }
                }
            }
        }
        FocusPanel::Signals => {
            if let Some(sig) = state.watched.get_mut(state.selected_signal_idx) {
                sig.pinned_by_ai = false;
                state.status_message = Some(format!("Pinned {}", sig.display_name));
            }
        }
        _ => {}
    }
}

fn handle_delete(state: &mut AppState) {
    match state.focus {
        FocusPanel::Signals | FocusPanel::Waveform => {
            if let Some(sig) = state.watched.get(state.selected_signal_idx).cloned() {
                state.remove_watched_signal(&sig.full_path);
                state.status_message = Some(format!("Removed {}", sig.display_name));
            }
        }
        FocusPanel::Markers if state.markers_tab == 0 => {
            if state.selected_marker_idx < state.markers.len() {
                let removed = state.markers.remove(state.selected_marker_idx);
                if state.selected_marker_idx >= state.markers.len() && !state.markers.is_empty() {
                    state.selected_marker_idx = state.markers.len() - 1;
                }
                state.status_message = Some(format!("Deleted marker '{}'", removed.label));
            }
        }
        _ => {}
    }
}
