use lazy_wave::{
    mcp::build_mcp_router,
    npi::{NpiClient, NpiStatus},
    rtl::RtlIndex,
    simlog::{LogSeverity, SimLog},
    state::{AppState, FocusPanel, HypothesisStatus},
    ui,
    wave::{Radix, TransitionDir, WaveEngine},
};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

fn example_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(name)
}

#[test]
fn wellen_queries_transitions_conditions_and_4state_formatting() {
    let mut wave = WaveEngine::open(example_path("axi_fifo_bug.vcd")).expect("open demo vcd");
    assert_eq!(wave.format_name(), "VCD");
    assert_eq!(wave.timescale_str(), "1ns");
    assert_eq!(wave.time_range(), (0, 1600));

    let scopes = wave.list_scopes(None, 4);
    assert!(scopes.iter().any(|s| s.full_path == "tb.u_dut.u_fifo"));

    let found = wave.search_signals("aw", None, 20);
    assert!(found.iter().any(|s| s.name == "awvalid"));
    assert!(found.iter().any(|s| s.name == "awready"));

    // Verify normal hex / dec / bin / signed formatting
    let wr_ptr = wave
        .get_value_at("tb.u_dut.u_fifo.wr_ptr", 1420, Radix::Hex)
        .expect("wr_ptr");
    assert_eq!(wr_ptr.formatted, "0x8");
    assert!(wr_ptr.changed_at_time);
    assert!(!wr_ptr.has_x);

    let wr_ptr_dec = wave
        .get_value_at("wr_ptr", 1420, Radix::Dec)
        .expect("wr_ptr dec");
    assert_eq!(wr_ptr_dec.formatted, "8");

    let wr_ptr_signed = wave
        .get_value_at("wr_ptr", 1420, Radix::Signed)
        .expect("wr_ptr signed");
    assert_eq!(wr_ptr_signed.formatted, "-8");

    // Verify 4-state X detection at T=1480ns and Z detection at T=1520ns
    let wdata_x = wave
        .get_value_at("wdata", 1480, Radix::Hex)
        .expect("wdata @ 1480");
    assert!(wdata_x.has_x);
    assert!(wdata_x.formatted.contains('X'));

    let rdata_z = wave
        .get_value_at("rdata", 1520, Radix::Hex)
        .expect("rdata @ 1520");
    assert!(rdata_z.has_z);
    assert!(rdata_z.formatted.contains('Z'));

    // Event-compressed changes window
    let changes = wave
        .get_changes(
            &["awvalid".to_string(), "awready".to_string(), "full".to_string()],
            1360,
            1500,
            50,
            Radix::Hex,
        )
        .expect("get_changes");
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].time, 1420);

    // Transition search: find X on wdata and rising edge on full
    let first_x = wave
        .find_transition("wdata", 0, TransitionDir::Next, Some("x"))
        .expect("find x")
        .expect("expected X transition");
    assert_eq!(first_x.time, 1480);

    let full_rise = wave
        .find_transition("full", 0, TransitionDir::Next, Some("rising"))
        .expect("find rising")
        .expect("expected full rising");
    assert_eq!(full_rise.time, 1420);

    // Condition search: handshake stall awvalid == 1 && awready == 0
    let stalls = wave
        .find_condition("awvalid == 1 && awready == 0", None, None, 10)
        .expect("find_condition");
    assert_eq!(stalls.len(), 1);
    assert_eq!(stalls[0].start_time, 1420);
    assert_eq!(stalls[0].end_time, 1600);
}

#[test]
fn rtl_driver_lookup_and_simlog_parsing() {
    let rtl = RtlIndex::load_dir(example_path(""));
    assert!(!rtl.is_empty());

    let drivers = rtl.find_drivers("tb.u_dut.u_fifo.full");
    assert!(!drivers.is_empty());
    assert!(drivers.iter().any(|d| d.kind == "nonblocking_assign"));

    let snip = rtl
        .get_snippet("axi_fifo_bug.sv", 46, 4)
        .expect("rtl snippet");
    assert!(snip.lines.iter().any(|(_, txt)| txt.contains("full <=")));

    let log = SimLog::load_file(example_path("sim.log")).expect("load sim.log");
    let errs = log.errors();
    assert!(errs.len() >= 3);
    assert!(
        errs.iter()
            .any(|e| e.severity == LogSeverity::Error && e.timestamp == Some(1480))
    );
    assert!(
        errs.iter()
            .any(|e| e.severity == LogSeverity::Fatal && e.timestamp == Some(1580))
    );
}

#[test]
fn tui_renders_waveform_annotations_and_rtl_cleanly() {
    let wave = WaveEngine::open(example_path("axi_fifo_bug.vcd")).unwrap();
    let rtl = RtlIndex::load_dir(example_path(""));
    let simlog = SimLog::load_file(example_path("sim.log")).unwrap();
    let mut state = AppState::new(
        wave,
        rtl,
        simlog,
        example_path("axi_fifo_bug.vcd"),
        Some(example_path("")),
        Some(example_path("sim.log")),
        "127.0.0.1:8081".to_string(),
        None,
    );

    state.add_watched_signal("wdata", Some(Radix::Hex), true).unwrap();
    state.jump_time(1420, Some(200));
    state.add_marker(1420, "Stall begins".to_string(), true);
    state.add_annotation(
        1420,
        Some("tb.u_dut.u_fifo.wdata".to_string()),
        "full flag stuck high after wrap".to_string(),
    );

    let backend = TestBackend::new(140, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| ui::draw(f, &mut state)).unwrap();

    let buf = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..40 {
        for x in 0..140 {
            screen.push_str(buf[(x, y)].symbol());
        }
        screen.push('\n');
    }

    assert!(screen.contains("[1] Session & Baton"));
    assert!(screen.contains("[0] Waveform: T=1420ns"));
    assert!(screen.contains("BATON: USER"));
    assert!(screen.contains("[agy] @1420ns"));
    assert!(screen.contains("axi_fifo_bug.sv"));
}

#[tokio::test]
async fn mcp_streamable_http_end_to_end() {
    let wave = WaveEngine::open(example_path("axi_fifo_bug.vcd")).unwrap();
    let rtl = RtlIndex::load_dir(example_path(""));
    let simlog = SimLog::load_file(example_path("sim.log")).unwrap();
    let state = Arc::new(RwLock::new(AppState::new(
        wave,
        rtl,
        simlog,
        example_path("axi_fifo_bug.vcd"),
        Some(example_path("")),
        Some(example_path("sim.log")),
        "127.0.0.1:0".to_string(),
        None,
    )));

    let cancel = CancellationToken::new();
    let router = build_mcp_router(state.clone(), cancel.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_cancel = cancel.clone();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                server_cancel.cancelled().await;
            })
            .await;
    });

    let url = format!("http://{addr}/mcp");
    let client = reqwest::Client::new();

    // 1. Initialize MCP session
    let init_resp = client
        .post(&url)
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "e2e-test", "version": "0.1.0" }
            }
        }))
        .send()
        .await
        .expect("initialize request");
    assert!(
        init_resp.status().is_success(),
        "initialize failed: {}",
        init_resp.status()
    );
    let session_id = init_resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let _init_body = init_resp.text().await.unwrap();

    // Helper to invoke JSON-RPC over Streamable HTTP (handling JSON or SSE payload)
    async fn mcp_post(
        client: &reqwest::Client,
        url: &str,
        session_id: Option<&str>,
        payload: Value,
    ) -> Value {
        let mut req = client
            .post(url)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json");
        if let Some(sid) = session_id {
            req = req.header("mcp-session-id", sid);
        }
        let resp = req.json(&payload).send().await.expect("mcp post");
        assert!(resp.status().is_success(), "status={}", resp.status());
        let txt = resp.text().await.unwrap();
        if let Ok(v) = serde_json::from_str::<Value>(&txt) {
            return v;
        }
        // Parse SSE data line if response used text/event-stream
        for line in txt.lines() {
            if let Some(data) = line.strip_prefix("data:") {
                let trimmed = data.trim();
                if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                    return v;
                }
            }
        }
        panic!("could not parse MCP response: {txt}");
    }

    // Send initialized notification
    let mut notif_req = client
        .post(&url)
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json");
    if let Some(ref sid) = session_id {
        notif_req = notif_req.header("mcp-session-id", sid);
    }
    let notif_resp = notif_req
        .json(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }))
        .send()
        .await
        .unwrap();
    assert!(notif_resp.status().is_success());

    // 2. List tools and confirm all expected tools are registered
    let list_res = mcp_post(
        &client,
        &url,
        session_id.as_deref(),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
    )
    .await;
    let tools = list_res["result"]["tools"]
        .as_array()
        .expect("tools array");
    let tool_names: Vec<&str> = tools
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for required in [
        "wave_get_context",
        "wave_list_scopes",
        "wave_search_signals",
        "wave_add_signal",
        "wave_remove_signal",
        "wave_get_values",
        "wave_get_changes",
        "wave_find_transition",
        "wave_find_condition",
        "wave_jump_time",
        "wave_set_marker",
        "wave_search_log",
        "wave_get_rtl",
        "wave_find_rtl_drivers",
        "wave_find_rtl_loads",
        "wave_annotate_time",
        "wave_log_hypothesis",
        "sim_rerun",
    ] {
        assert!(
            tool_names.contains(&required),
            "missing tool {required} in {tool_names:?}"
        );
    }

    // 3. Call wave_find_condition, wave_jump_time, wave_annotate_time, wave_log_hypothesis
    let cond_res = mcp_post(
        &client,
        &url,
        session_id.as_deref(),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "wave_find_condition",
                "arguments": { "expr": "awvalid == 1 && awready == 0" }
            }
        }),
    )
    .await;
    let cond_text = cond_res["result"]["content"][0]["text"]
        .as_str()
        .expect("tool text");
    assert!(cond_text.contains("1420"), "cond_text={cond_text}");

    let _ = mcp_post(
        &client,
        &url,
        session_id.as_deref(),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "wave_jump_time",
                "arguments": { "time": 1420, "window": 200 }
            }
        }),
    )
    .await;

    let _ = mcp_post(
        &client,
        &url,
        session_id.as_deref(),
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "wave_annotate_time",
                "arguments": {
                    "time": 1420,
                    "signal": "full",
                    "note": "sticky full flag after wrap"
                }
            }
        }),
    )
    .await;

    let _ = mcp_post(
        &client,
        &url,
        session_id.as_deref(),
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "wave_log_hypothesis",
                "arguments": {
                    "id": "H1",
                    "status": "CONFIRMED",
                    "summary": "Sticky full latch in axi_fifo_bug.sv causes deadlock",
                    "patch": "--- a/axi_fifo_bug.sv\n+++ b/axi_fifo_bug.sv\n- full <= 1'b1;\n+ full <= next_full;"
                }
            }
        }),
    )
    .await;

    // 4. Verify live shared AppState mutations reflect in the TUI session!
    {
        let st = state.read().await;
        assert_eq!(st.cursor_time, 1420);
        assert_eq!(st.annotations.len(), 1);
        assert_eq!(st.annotations[0].time, 1420);
        assert_eq!(st.hypotheses.len(), 1);
        assert_eq!(st.hypotheses[0].status, HypothesisStatus::Confirmed);
        assert!(st.mcp_call_count >= 4);
    }

    cancel.cancel();
    let _ = server.await;
}

#[test]
fn fsdb_bridge_lazy_loading_conditions_and_tui() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let tmp_dir = std::env::temp_dir().join(format!(
        "lazy_wave_fsdb_test_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();

    let bridge_path = tmp_dir.join("mock_fsdb_bridge.py");
    let fake_fsdb = tmp_dir.join("demo.fsdb");
    fs::write(&fake_fsdb, b"MOCK_FSDB").unwrap();

    let script = r#"#!/usr/bin/env python3
import json, sys

PREFIX = "@@LW_JSON@@"
SIGNALS = {
    1: [[0, "0"], [10, "1"], [20, "0"], [1420, "0"], [1430, "1"]],
    2: [[0, "0"], [60, "1"], [1600, "1"]],
    3: [[0, "1"], [1420, "0"]],
    4: [[0, "0"], [1420, "1"]],
    5: [[0, "0000"], [1420, "1000"]],
    6: [[0, "00000000000000000000000000000000"], [1480, "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"]],
    7: [[0, "00000000000000000000000000000000"], [1520, "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"]],
}

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    req = json.loads(raw)
    op = req.get("op")
    # Simulate noisy Synopsys libnffr stdout chatter that must be ignored
    print("Info: [nffr] Synopsys FSDB Reader banner chatter", flush=True)
    if op == "open":
        resp = {
            "ok": True,
            "timescale": "1ns",
            "min_time": 0,
            "max_time": 1600,
            "scopes": [
                {"full_path": "tb", "name": "tb", "depth": 0, "signal_count": 0, "child_scope_count": 1},
                {"full_path": "tb.u_fifo", "name": "u_fifo", "depth": 1, "signal_count": 7, "child_scope_count": 0},
            ],
            "vars": [
                {"idcode": 1, "full_path": "tb.u_fifo.clk", "name": "clk", "display_name": "clk", "scope": "tb.u_fifo", "width": 1},
                {"idcode": 2, "full_path": "tb.u_fifo.awvalid", "name": "awvalid", "display_name": "awvalid", "scope": "tb.u_fifo", "width": 1},
                {"idcode": 3, "full_path": "tb.u_fifo.awready", "name": "awready", "display_name": "awready", "scope": "tb.u_fifo", "width": 1},
                {"idcode": 4, "full_path": "tb.u_fifo.full", "name": "full", "display_name": "full", "scope": "tb.u_fifo", "width": 1},
                {"idcode": 5, "full_path": "tb.u_fifo.wr_ptr", "name": "wr_ptr", "display_name": "wr_ptr[3:0]", "scope": "tb.u_fifo", "width": 4},
                {"idcode": 6, "full_path": "tb.u_fifo.wdata", "name": "wdata", "display_name": "wdata[31:0]", "scope": "tb.u_fifo", "width": 32},
                {"idcode": 7, "full_path": "tb.u_fifo.rdata", "name": "rdata", "display_name": "rdata[31:0]", "scope": "tb.u_fifo", "width": 32},
            ],
        }
        print(PREFIX + json.dumps(resp), flush=True)
    elif op == "load_signals":
        ids = req.get("idcodes", [])
        out = [{"idcode": i, "changes": SIGNALS.get(i, [])} for i in ids]
        print(PREFIX + json.dumps({"ok": True, "signals": out}), flush=True)
    elif op == "close":
        print(PREFIX + json.dumps({"ok": True}), flush=True)
        break
"#;
    fs::write(&bridge_path, script).unwrap();
    let mut perms = fs::metadata(&bridge_path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&bridge_path, perms).unwrap();

    let mut wave =
        WaveEngine::open_with_bridge(&fake_fsdb, Some(&bridge_path)).expect("open fsdb via bridge");
    assert_eq!(wave.format_name(), "FSDB");
    assert_eq!(wave.timescale_str(), "1ns");
    assert_eq!(wave.time_range(), (0, 1600));
    assert_eq!(wave.total_signal_count(), 7);
    // Lazy loading: zero signals loaded at open!
    assert_eq!(wave.loaded_signal_count(), 0);

    let wr_ptr = wave
        .get_value_at("tb.u_fifo.wr_ptr", 1420, Radix::Hex)
        .expect("wr_ptr");
    assert_eq!(wr_ptr.formatted, "0x8");
    assert!(wr_ptr.changed_at_time);
    assert_eq!(wave.loaded_signal_count(), 1);

    let wdata_x = wave
        .get_value_at("wdata", 1480, Radix::Hex)
        .expect("wdata X");
    assert!(wdata_x.has_x);

    let rdata_z = wave
        .get_value_at("rdata", 1520, Radix::Hex)
        .expect("rdata Z");
    assert!(rdata_z.has_z);

    let full_rise = wave
        .find_transition("full", 0, TransitionDir::Next, Some("rising"))
        .expect("find rising")
        .expect("expected rising edge");
    assert_eq!(full_rise.time, 1420);

    let stalls = wave
        .find_condition("awvalid == 1 && awready == 0", None, None, 10)
        .expect("fsdb condition");
    assert_eq!(stalls.len(), 1);
    assert_eq!(stalls[0].start_time, 1420);
    assert_eq!(stalls[0].end_time, 1600);

    // Render TUI over FSDB session
    let mut state = AppState::new(
        wave,
        RtlIndex::empty(),
        SimLog::empty(),
        fake_fsdb.clone(),
        None,
        None,
        "127.0.0.1:8081".to_string(),
        None,
    );
    state.jump_time(1420, Some(200));

    let backend = TestBackend::new(120, 35);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| ui::draw(f, &mut state)).unwrap();

    let buf = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..35 {
        for x in 0..120 {
            screen.push_str(buf[(x, y)].symbol());
        }
        screen.push('\n');
    }
    assert!(screen.contains("FSDB"));
    assert!(screen.contains("[0] Waveform: T=1420ns"));

    drop(state);
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn verdi_npi_daidir_bridge_enums_drivers_and_idle_release() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let tmp_dir = std::env::temp_dir().join(format!(
        "lazy_wave_npi_test_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();

    let fake_daidir = tmp_dir.join("simv.daidir");
    fs::create_dir_all(&fake_daidir).unwrap();
    let bridge_path = tmp_dir.join("mock_npi_bridge.py");
    let rtl_file = example_path("axi_fifo_bug.sv");

    let script = format!(
        r#"#!/usr/bin/env python3
import json, sys

PREFIX = "@@LW_NPI@@"
RTL = {rtl:?}

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    req = json.loads(raw)
    op = req.get("op")
    # Simulate Verdi FlexLM / NPI startup chatter
    print("Info: [NPI] Checked out Verdi license seat", flush=True)
    if op == "open":
        print(PREFIX + json.dumps({{
            "ok": True,
            "daidir": req.get("daidir"),
            "top_instances": ["tb"],
            "scope_modules": {{
                "tb": "tb_top",
                "tb.u_dut": "axi_dut",
                "tb.u_dut.u_fifo": "axi_fifo",
            }},
        }}), flush=True)
    elif op == "get_drivers":
        print(PREFIX + json.dumps({{
            "ok": True,
            "signal": req.get("signal"),
            "matches": [{{
                "file": RTL,
                "line": 46,
                "kind": "npi_driver",
                "text": "full <= 1'b1; // Faulty latch keeps full stuck high after wrap-around",
            }}],
        }}), flush=True)
    elif op == "get_loads":
        print(PREFIX + json.dumps({{
            "ok": True,
            "signal": req.get("signal"),
            "matches": [{{
                "file": RTL,
                "line": 24,
                "kind": "npi_load",
                "text": "assign awready = !full;",
            }}],
        }}), flush=True)
    elif op == "get_type_info":
        sig = req.get("signal", "")
        if sig.endswith("wr_ptr"):
            print(PREFIX + json.dumps({{
                "ok": True,
                "signal": sig,
                "type_name": "axi_pkg::ptr_state_e",
                "enum_map": {{"0": "PTR_ZERO", "8": "WRAP_STALL"}},
            }}), flush=True)
        else:
            print(PREFIX + json.dumps({{
                "ok": True,
                "signal": sig,
                "type_name": "logic",
                "enum_map": {{}},
            }}), flush=True)
    elif op == "close":
        print(PREFIX + json.dumps({{"ok": True}}), flush=True)
        break
"#,
        rtl = rtl_file.to_string_lossy()
    );

    fs::write(&bridge_path, script).unwrap();
    let mut perms = fs::metadata(&bridge_path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&bridge_path, perms).unwrap();

    let wave = WaveEngine::open(example_path("axi_fifo_bug.vcd")).unwrap();
    let mut state = AppState::new(
        wave,
        RtlIndex::empty(),
        SimLog::empty(),
        example_path("axi_fifo_bug.vcd"),
        None,
        None,
        "127.0.0.1:8081".to_string(),
        None,
    );

    let npi = NpiClient::connect(&fake_daidir, Some(&bridge_path), 600).expect("connect mock npi");
    assert_eq!(npi.status(), &NpiStatus::Active);
    assert_eq!(npi.scope_module("tb.u_dut.u_fifo"), Some("axi_fifo"));
    state.attach_npi(npi);

    // Watch wr_ptr (which gets enum_map {"8": "WRAP_STALL"} from NPI) and jump to 1420ns
    state.add_watched_signal("wr_ptr", Some(Radix::Hex), false).unwrap();
    state.selected_signal_idx = state.watched.len() - 1;
    state.jump_time(1420, Some(200));

    let drivers = state.find_rtl_drivers("full");
    assert_eq!(drivers.len(), 1);
    assert_eq!(drivers[0].kind, "npi_driver");
    assert_eq!(drivers[0].line, 46);

    let loads = state.find_rtl_loads("full");
    assert_eq!(loads.len(), 1);
    assert_eq!(loads[0].kind, "npi_load");
    assert_eq!(loads[0].line, 24);

    // Render with [2] Hierarchy focused to verify `u_fifo : axi_fifo`, NPI badge, enum label, and RTL pane
    state.focus = FocusPanel::Hierarchy;
    let backend = TestBackend::new(150, 42);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| ui::draw(f, &mut state)).unwrap();

    let buf = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..42 {
        for x in 0..150 {
            screen.push_str(buf[(x, y)].symbol());
        }
        screen.push('\n');
    }
    assert!(screen.contains("NPI:active"), "screen missing NPI active:\n{screen}");
    assert!(screen.contains("u_fifo : axi_fifo"), "screen missing module type:\n{screen}");
    assert!(screen.contains("WRAP_STALL"), "screen missing enum label:\n{screen}");
    assert!(screen.contains("axi_fifo_bug.sv:46"), "screen missing NPI RTL driver:\n{screen}");

    // Also render with [1] Session focused to verify full KDB: simv.daidir • NPI: active
    state.focus = FocusPanel::Session;
    terminal.draw(|f| ui::draw(f, &mut state)).unwrap();
    let buf2 = terminal.backend().buffer();
    let mut screen2 = String::new();
    for y in 0..42 {
        for x in 0..150 {
            screen2.push_str(buf2[(x, y)].symbol());
        }
        screen2.push('\n');
    }
    assert!(screen2.contains("KDB: simv.daidir"), "screen2 missing KDB status:\n{screen2}");
    assert!(screen2.contains("NPI: active"), "screen2 missing expanded NPI active:\n{screen2}");

    // Verify license release on idle disconnect preserves cached hierarchy & enum labels
    state.npi.as_mut().unwrap().disconnect();
    assert_eq!(state.npi.as_ref().unwrap().status(), &NpiStatus::Idle);
    assert_eq!(state.scope_module_name("tb.u_dut.u_fifo"), Some("axi_fifo"));
    assert_eq!(state.enum_label_for("tb.u_dut.u_fifo.wr_ptr", "1000"), Some("WRAP_STALL"));

    drop(state);
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
#[ignore]
fn preview_crisp_tui() {
    let wave = WaveEngine::open(example_path("axi_fifo_bug.vcd")).unwrap();
    let rtl = RtlIndex::load_dir(example_path(""));
    let simlog = SimLog::load_file(example_path("sim.log")).unwrap();
    let mut state = AppState::new(
        wave,
        rtl,
        simlog,
        example_path("axi_fifo_bug.vcd"),
        Some(example_path("")),
        Some(example_path("sim.log")),
        "127.0.0.1:8081".to_string(),
        None,
    );
    state.watched.clear();
    for s in ["clk", "awvalid", "awready", "wr_ptr", "wdata"] {
        state.add_watched_signal(s, Some(Radix::Hex), s == "wdata").unwrap();
    }
    state.selected_signal_idx = 3; // wr_ptr
    state.jump_time(1420, Some(160));
    state.add_marker(1420, "Stall begins".to_string(), true);
    state.add_annotation(
        1420,
        Some("tb.u_dut.u_fifo.wr_ptr".to_string()),
        "full flag stuck high after wrap".to_string(),
    );
    let backend = TestBackend::new(145, 38);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| ui::draw(f, &mut state)).unwrap();
    let buf = terminal.backend().buffer();
    for y in 0..38 {
        let mut line = String::new();
        for x in 0..145 {
            line.push_str(buf[(x, y)].symbol());
        }
        println!("{line}");
    }
}

#[tokio::test]
async fn web_canvas_ui_and_live_action_sync() {
    let wave = WaveEngine::open(example_path("axi_fifo_bug.vcd")).unwrap();
    let rtl = RtlIndex::load_dir(example_path(""));
    let simlog = SimLog::load_file(example_path("sim.log")).unwrap();
    let state = Arc::new(RwLock::new(AppState::new(
        wave,
        rtl,
        simlog,
        example_path("axi_fifo_bug.vcd"),
        Some(example_path("")),
        Some(example_path("sim.log")),
        "127.0.0.1:0".to_string(),
        None,
    )));

    let cancel = CancellationToken::new();
    let router = build_mcp_router(state.clone(), cancel.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let sc = cancel.clone();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move { sc.cancelled().await })
            .await;
    });

    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // 1. HTML5 Canvas UI served on /
    let html = client
        .get(format!("{base}/"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(html.contains("<canvas id=\"waveCanvas\">"));
    assert!(html.contains("lazy-wave"));

    // 2. Add wdata & jump via POST /api/action
    let add_res: Value = client
        .post(format!("{base}/api/action"))
        .json(&json!({ "op": "add_signal", "signal": "wdata" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(add_res["ok"], true);

    let cond_res: Value = client
        .post(format!("{base}/api/action"))
        .json(&json!({ "op": "find_condition", "expr": "awvalid == 1 && awready == 0" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cond_res["ok"], true);
    assert_eq!(cond_res["count"], 1);

    // 3. Verify GET /api/state returns exact pixel-accurate segments + cursor at 1420ns
    let snap: Value = client
        .get(format!("{base}/api/state"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(snap["cursor_time"], 1420);
    assert_eq!(snap["format"], "VCD");
    let sigs = snap["signals"].as_array().unwrap();
    let wdata = sigs
        .iter()
        .find(|s| s["full_path"] == "tb.u_dut.u_fifo.wdata")
        .expect("wdata in web state");
    let segs = wdata["segments"].as_array().unwrap();
    assert!(
        segs.iter().any(|seg| seg["x"] == true && seg["s"] == 1480),
        "expected X segment starting at 1480ns in {segs:?}"
    );
    assert!(snap["rtl"]["file"].as_str().unwrap().contains("axi_fifo_bug.sv"));

    // 4. Verify /api/log full log & errors-only endpoints
    let log_all: Value = client
        .get(format!("{base}/api/log?mode=all"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(log_all["ok"], true);
    assert!(log_all["total_lines"].as_u64().unwrap() >= 8);
    assert_eq!(log_all["lines"].as_array().unwrap().len(), log_all["total_lines"].as_u64().unwrap() as usize);

    let log_errs: Value = client
        .get(format!("{base}/api/log?mode=errors"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(log_errs["lines"].as_array().unwrap().len() >= 3);

    cancel.cancel();
    let _ = server.await;
}

#[tokio::test]
async fn web_multi_instance_hierarchy_groups_revision_and_trace() {
    use std::fs;

    let tmp_dir = std::env::temp_dir().join(format!(
        "lazy_wave_multi_inst_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();
    let vcd_path = tmp_dir.join("multi_inst.vcd");

    let multi_vcd = r#"$timescale 1ns $end
$scope module tb $end
  $var wire 1 ! clk $end
  $scope module u_ch0 $end
    $scope module u_fifo $end
      $var wire 1 " awvalid $end
      $var wire 1 # awready $end
      $var wire 1 $ full $end
      $var wire 4 % wr_ptr [3:0] $end
    $upscope $end
  $upscope $end
  $scope module u_ch1 $end
    $scope module u_fifo $end
      $var wire 1 & awvalid $end
      $var wire 1 ' awready $end
      $var wire 1 ( full $end
      $var wire 4 ) wr_ptr [3:0] $end
    $upscope $end
  $upscope $end
$upscope $end
$enddefinitions $end
$dumpvars
0!
1"
1#
0$
b0001 %
1&
1'
0(
b0010 )
$end
#10
1!
#20
0!
0#
1$
b1000 %
#30
1!
"#;
    fs::write(&vcd_path, multi_vcd).unwrap();

    let wave = WaveEngine::open(&vcd_path).unwrap();
    let rtl = RtlIndex::load_dir(example_path(""));
    let mut app = AppState::new(
        wave,
        rtl,
        SimLog::empty(),
        vcd_path.clone(),
        Some(example_path("")),
        None,
        "127.0.0.1:0".to_string(),
        None,
    );
    app.watched.clear();
    let state = Arc::new(RwLock::new(app));

    let cancel = CancellationToken::new();
    let router = build_mcp_router(state.clone(), cancel.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let sc = cancel.clone();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move { sc.cancelled().await })
            .await;
    });

    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // 1. Lazy scope tree: top-level returns only `tb`, children returns `u_ch0` & `u_ch1`, filter finds both `u_fifo`
    let root_scopes: Value = client
        .get(format!("{base}/api/scopes"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(root_scopes["scopes"].as_array().unwrap().len(), 1);
    assert_eq!(root_scopes["scopes"][0]["full_path"], "tb");

    let ch_scopes: Value = client
        .get(format!("{base}/api/scopes?parent=tb"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ch_scopes["scopes"].as_array().unwrap().len(), 2);

    let filtered: Value = client
        .get(format!("{base}/api/scopes?filter=u_fifo"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(filtered["scopes"].as_array().unwrap().len(), 2);

    // 2. Bulk-add signals from BOTH u_fifo instances into separate groups
    let r0: Value = client
        .post(format!("{base}/api/action"))
        .json(&json!({ "op": "add_scope_signals", "scope": "tb.u_ch0.u_fifo", "group": "u_ch0.u_fifo" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r0["added"], 4);

    let r1: Value = client
        .post(format!("{base}/api/action"))
        .json(&json!({ "op": "add_scope_signals", "scope": "tb.u_ch1.u_fifo", "group": "u_ch1.u_fifo" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r1["added"], 4);

    // 3. Verify smart disambiguation separates u_ch0 vs u_ch1 duplicate signal names
    let snap: Value = client
        .get(format!("{base}/api/state"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rev = snap["revision"].as_u64().unwrap();
    let sigs = snap["signals"].as_array().unwrap();
    assert_eq!(sigs.len(), 8);
    let ch0_ptr = sigs
        .iter()
        .find(|s| s["full_path"] == "tb.u_ch0.u_fifo.wr_ptr")
        .unwrap();
    let ch1_ptr = sigs
        .iter()
        .find(|s| s["full_path"] == "tb.u_ch1.u_fifo.wr_ptr")
        .unwrap();
    assert_eq!(ch0_ptr["smart_name"], "u_ch0.u_fifo.wr_ptr[3:0]");
    assert_eq!(ch1_ptr["smart_name"], "u_ch1.u_fifo.wr_ptr[3:0]");
    assert_eq!(ch0_ptr["group"], "u_ch0.u_fifo");

    // 4. Revision-gated polling returns unchanged=true with zero recomputation
    let noop: Value = client
        .get(format!("{base}/api/state?since={rev}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(noop["unchanged"], true);

    // 5. Collapse group omits segments for collapsed rows, and move_signal reorders
    let _: Value = client
        .post(format!("{base}/api/action"))
        .json(&json!({ "op": "toggle_group", "group": "u_ch1.u_fifo" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let snap2: Value = client
        .get(format!("{base}/api/state?since={rev}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(snap2["unchanged"], false);
    let collapsed_sig = snap2["signals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["full_path"] == "tb.u_ch1.u_fifo.wr_ptr")
        .unwrap();
    assert!(collapsed_sig["segments"].as_array().unwrap().is_empty());

    // 6. Trace drivers returns RTL assignment + candidate related signal `full` in same scope
    let trace: Value = client
        .post(format!("{base}/api/action"))
        .json(&json!({ "op": "trace_drivers", "signal": "tb.u_ch0.u_fifo.awready" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(trace["ok"], true);
    let cands = trace["candidate_signals"].as_array().unwrap();
    assert!(
        cands.iter().any(|c| c == "tb.u_ch0.u_fifo.full"),
        "expected tb.u_ch0.u_fifo.full in candidates: {cands:?}"
    );

    cancel.cancel();
    let _ = server.await;
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn kitty_pixel_waveform_renders_and_encodes_protocol() {
    use lazy_wave::kitty;
    use ratatui::layout::Rect;

    let wave = WaveEngine::open(example_path("axi_fifo_bug.vcd")).unwrap();
    let rtl = RtlIndex::load_dir(example_path(""));
    let simlog = SimLog::load_file(example_path("sim.log")).unwrap();
    let mut state = AppState::new(
        wave,
        rtl,
        simlog,
        example_path("axi_fifo_bug.vcd"),
        Some(example_path("")),
        Some(example_path("sim.log")),
        "127.0.0.1:8081".to_string(),
        None,
    );
    state.kitty_graphics = true;
    state.add_watched_signal("wdata", Some(Radix::Hex), true).unwrap();
    state.jump_time(1420, Some(200));
    state.add_annotation(
        1420,
        Some("tb.u_dut.u_fifo.wdata".to_string()),
        "stall".to_string(),
    );

    // Draw once through Ratatui to confirm kitty_viewport is populated
    let backend = TestBackend::new(130, 36);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| ui::draw(f, &mut state)).unwrap();
    let (rect, start_sig, rows_per_sig) = state
        .kitty_viewport
        .expect("kitty_viewport should be populated when kitty_graphics=true");
    assert!(rect.width > 20 && rect.height > 6);

    let canvas = kitty::render_waveform_canvas(&mut state, rect, 9, 18, start_sig, rows_per_sig);
    assert_eq!(canvas.data.len(), (canvas.width * canvas.height * 3) as usize);
    // Verify non-background pixels were actually drawn (traces, ruler, cursor)
    assert!(canvas.data.chunks_exact(3).any(|px| px != [11, 15, 23]));

    let seq = kitty::encode_kitty_sequence(&canvas, Rect::new(30, 2, 40, 14), 1);
    assert!(seq.contains("\x1b_Ga=T,f=24,"));
    assert!(seq.contains(",i=1,q=2,C=1,m="));
    assert!(seq.ends_with("\x1b[u"));
}

#[test]
fn tui_hierarchy_filter_by_instance_and_module() {
    use lazy_wave::state::ScopeFilterMode;

    let wave = WaveEngine::open(example_path("axi_fifo_bug.vcd")).unwrap();
    let mut state = AppState::new(
        wave,
        RtlIndex::empty(),
        SimLog::empty(),
        example_path("axi_fifo_bug.vcd"),
        None,
        None,
        "127.0.0.1:8081".to_string(),
        None,
    );
    state.focus = FocusPanel::Hierarchy;
    assert_eq!(state.visible_scopes().len(), 3);

    // Filter by instance name
    state.set_scope_filter("u_fifo".to_string(), ScopeFilterMode::Instance);
    let vis = state.visible_scopes();
    assert_eq!(vis.len(), 1);
    assert_eq!(vis[0].full_path, "tb.u_dut.u_fifo");
    assert!(!state.scope_signals.is_empty());

    // Render [2] with active filter badge and full path
    let backend = TestBackend::new(130, 34);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| ui::draw(f, &mut state)).unwrap();
    let buf = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..34 {
        for x in 0..130 {
            screen.push_str(buf[(x, y)].symbol());
        }
        screen.push('\n');
    }
    assert!(screen.contains("Inst:\"u_fifo\" 1/3"));
    assert!(screen.contains("tb.u_dut.u_fifo (12 sig)"));

    // Clear filter restores full hierarchy
    state.set_scope_filter(String::new(), ScopeFilterMode::All);
    assert_eq!(state.visible_scopes().len(), 3);

    // Multi-occurrence value search stepping (n / N)
    let matches = state.wave.find_condition("clk == 1", None, None, 200).unwrap();
    assert!(matches.len() > 10);
    state.triggers.push(lazy_wave::state::TriggerEntry {
        expr: "clk == 1".to_string(),
        matches: matches.iter().map(|m| (m.start_time, m.end_time)).collect(),
    });
    state.active_trigger_idx = Some(0);
    state.jump_time(0, None);
    let (_, idx1, _, t1) = state.step_trigger_match(true).unwrap();
    let (_, idx2, _, t2) = state.step_trigger_match(true).unwrap();
    let (_, idx_back, _, t_back) = state.step_trigger_match(false).unwrap();
    assert_eq!(idx1, 1);
    assert_eq!(idx2, 2);
    assert!(t2 > t1);
    assert_eq!(idx_back, 1);
    assert_eq!(t_back, t1);
}

#[test]
fn startup_loads_zero_signals_and_renders_empty_hint() {
    let wave = WaveEngine::open(example_path("axi_fifo_bug.vcd")).unwrap();
    let mut state = AppState::new(
        wave,
        RtlIndex::empty(),
        SimLog::empty(),
        example_path("axi_fifo_bug.vcd"),
        None,
        None,
        "127.0.0.1:8081".to_string(),
        None,
    );
    assert!(state.watched.is_empty(), "watchlist should start empty");
    assert_eq!(
        state.wave.loaded_signal_count(),
        0,
        "zero signals should be loaded at startup"
    );
    assert_eq!(state.focus, FocusPanel::Hierarchy);

    // Even with kitty_graphics enabled, empty watchlist renders helpful guidance & no kitty blit
    state.kitty_graphics = true;
    let backend = TestBackend::new(130, 34);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| ui::draw(f, &mut state)).unwrap();
    assert!(state.kitty_viewport.is_none());

    let buf = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..34 {
        for x in 0..130 {
            screen.push_str(buf[(x, y)].symbol());
        }
        screen.push('\n');
    }
    assert!(
        screen.contains("No signals watched (0 loaded"),
        "expected empty startup hint in:\n{screen}"
    );
}

#[test]
fn value_and_condition_match_prefers_selected_handles_shorthands_and_wide_buses() {
    use std::fs;

    let tmp_dir = std::env::temp_dir().join(format!(
        "lazy_wave_match_test_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();
    let vcd_path = tmp_dir.join("match_cases.vcd");

    let wide_hi = format!("1{}", "0".repeat(247)) + "10101011"; // 256-bit: bit 255 = 1, low byte = 0xAB
    let wide_zero = "0".repeat(256);

    let vcd = format!(
        r#"$timescale 1ns $end
$scope module tb $end
  $var wire 1 ! clk $end
  $scope module u_ch0 $end
    $scope module u_fifo $end
      $var wire 4 " wr_ptr [3:0] $end
    $upscope $end
  $upscope $end
  $scope module u_ch1 $end
    $scope module u_fifo $end
      $var wire 4 # wr_ptr [3:0] $end
      $var wire 256 $ wide_bus [255:0] $end
      $var wire 8 % data [7:0] $end
    $upscope $end
  $upscope $end
$upscope $end
$enddefinitions $end
$dumpvars
0!
b0000 "
b0000 #
b{wide_zero} $
b00000000 %
$end
#10
1!
b0101 "
b0010 #
#20
0!
b0000 "
b0101 #
#30
1!
b1001 #
b{wide_hi} $
bxxxxxxxx %
#40
0!
b0001 #
bzzzzzzzz %
#50
1!
b0101 #
b00110011 %
"#
    );
    fs::write(&vcd_path, vcd).unwrap();

    let wave = WaveEngine::open(&vcd_path).unwrap();
    let mut state = AppState::new(
        wave,
        RtlIndex::empty(),
        SimLog::empty(),
        vcd_path.clone(),
        None,
        None,
        "127.0.0.1:8081".to_string(),
        None,
    );

    // Watch both instances' wr_ptr and select u_ch1's wr_ptr
    state
        .add_watched_signal("tb.u_ch0.u_fifo.wr_ptr", Some(Radix::Hex), false)
        .unwrap();
    state
        .add_watched_signal("tb.u_ch1.u_fifo.wr_ptr", Some(Radix::Hex), false)
        .unwrap();
    state.selected_signal_idx = 1; // tb.u_ch1.u_fifo.wr_ptr

    // 1. Single `=` resolves to selected u_ch1.wr_ptr (T=20 and T=50), NOT u_ch0 (T=10)!
    state.jump_time(0, None);
    let out = state.execute_value_or_condition_search("wr_ptr = 0x5", 50).unwrap();
    assert_eq!(out.matches.len(), 2);
    assert_eq!(out.jumped_time, Some(20));
    assert_eq!(state.cursor_time, 20);
    assert!(out.matches[0].values.contains_key("tb.u_ch1.u_fifo.wr_ptr"));
    // Step with n to second occurrence at T=50
    let (_, idx2, total, t2) = state.step_trigger_match(true).unwrap();
    assert_eq!((idx2, total, t2), (2, 2, 50));

    // 2. Shorthand `=0x9` and bare `4'h9` target selected u_ch1.wr_ptr (T=30)
    state.jump_time(0, None);
    let out_eq = state.execute_value_or_condition_search("=0x9", 50).unwrap();
    assert_eq!(out_eq.jumped_time, Some(30));
    state.jump_time(0, None);
    let out_lit = state.execute_value_or_condition_search("4'h9", 50).unwrap();
    assert_eq!(out_lit.jumped_time, Some(30));

    // 3. Bit-range display name `wr_ptr[3:0] == 4'h9` and sub-bit slice `wr_ptr[3] == 1`
    state.jump_time(0, None);
    let out_range = state
        .execute_value_or_condition_search("wr_ptr[3:0] == 4'h9", 50)
        .unwrap();
    assert_eq!(out_range.jumped_time, Some(30));
    state.jump_time(0, None);
    let out_bit = state
        .execute_value_or_condition_search("wr_ptr[3] == 1", 50)
        .unwrap();
    assert_eq!(out_bit.jumped_time, Some(30));

    // 4. Arbitrary-width 256-bit bus equality + single `&` logical AND (no infinite loop!)
    state
        .add_watched_signal("tb.u_ch1.u_fifo.wide_bus", Some(Radix::Hex), false)
        .unwrap();
    state.selected_signal_idx = 2;
    let hex_256 = format!("0x8{}_ab", "0".repeat(61));
    state.jump_time(0, None);
    let out_wide = state
        .execute_value_or_condition_search(&format!("wide_bus = {hex_256} & wr_ptr = 0x9"), 50)
        .unwrap();
    assert_eq!(out_wide.jumped_time, Some(30));

    // 5. 4-state X / Z matching (`=x`, `!= x`, `=z`)
    state
        .add_watched_signal("tb.u_ch1.u_fifo.data", Some(Radix::Hex), false)
        .unwrap();
    state.selected_signal_idx = 3;
    state.jump_time(0, None);
    let out_x = state.execute_value_or_condition_search("=x", 50).unwrap();
    assert_eq!(out_x.jumped_time, Some(30));
    let out_z = state.execute_value_or_condition_search("=8'hz", 50).unwrap();
    assert_eq!(out_z.jumped_time, Some(40));
    let out_not_x = state.execute_value_or_condition_search("data != x", 50).unwrap();
    assert!(out_not_x.matches.iter().any(|m| m.start_time == 0));
    assert!(out_not_x.matches.iter().all(|m| m.start_time != 30));

    // 6. Shorthand edge search `rising` on clk + multi-match stepping
    state.add_watched_signal("tb.clk", Some(Radix::Bin), false).unwrap();
    state.selected_signal_idx = 4;
    state.jump_time(0, None);
    let out_rise = state.execute_value_or_condition_search("rising", 50).unwrap();
    assert_eq!(out_rise.matches.len(), 3); // T=10, 30, 50
    assert_eq!(out_rise.jumped_time, Some(10));
    let (_, r2, _, rt2) = state.step_trigger_match(true).unwrap();
    assert_eq!((r2, rt2), (2, 30));

    // 7. Zero matches produces clean "No matches" message (not "match 1/0")
    let out_none = state.execute_value_or_condition_search("wr_ptr = 0xf", 50).unwrap();
    assert!(out_none.matches.is_empty());
    assert!(out_none.status_line.contains("No matches"));

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn fsdb_compact_open_and_windowed_cache_refill() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let tmp_dir = std::env::temp_dir().join(format!(
        "lazy_wave_fsdb_win_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();

    let bridge_path = tmp_dir.join("mock_window_bridge.py");
    let fake_fsdb = tmp_dir.join("huge.fsdb");
    fs::write(&fake_fsdb, b"MOCK_HUGE_FSDB").unwrap();

    // Mock bridge emitting compact `scopes_c`/`vars_c` and enforcing a small cap (20 changes/call)
    // to exercise windowed refill, cache hits, zoomed-out no-thrash, and backward jumps.
    let script = r#"#!/usr/bin/env python3
import json, sys

PREFIX = "@@LW_JSON@@"
# Signal 1 (clk): toggles every 10ns from 0..1000ns (101 transitions)
# Signal 2 (cnt[7:0]): increments every 10ns from 0..1000ns (101 transitions)
# Signal 3 (flag): low-toggle signal (only 2 transitions across whole sim)
SIGNALS = {
    1: [[t, "1" if ((t // 10) % 2 == 1) else "0"] for t in range(0, 1001, 10)],
    2: [[t, f"{(t // 10) & 0xff:08b}"] for t in range(0, 1001, 10)],
    3: [[0, "0"], [720, "1"]],
}
MAX_CAP = 20

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    req = json.loads(raw)
    op = req.get("op")
    if op == "open":
        resp = {
            "ok": True,
            "timescale": "1ns",
            "min_time": 0,
            "max_time": 1000,
            "scopes_c": [
                [-1, "tb", 0, 1],
                [0, "u_core", 3, 0],
            ],
            "vars_c": [
                [1, 1, "clk", 0, 0],
                [2, 1, "cnt", 7, 0],
                [3, 1, "flag", 0, 0],
            ],
        }
        print(PREFIX + json.dumps(resp), flush=True)
    elif op == "load_signals":
        ids = req.get("idcodes", [])
        req_start = req.get("start_time", 0)
        req_end = req.get("end_time", 1000)
        cap = min(req.get("max_changes", MAX_CAP), MAX_CAP)
        out = []
        for i in ids:
            all_ch = SIGNALS.get(i, [])
            # Emulate ffrGotoXTag(req_start): start at last VC <= req_start
            start_idx = 0
            for idx, (t, _) in enumerate(all_ch):
                if t <= req_start:
                    start_idx = idx
                else:
                    break
            changes = []
            truncated = False
            hit_end = False
            last_t = req_start
            for t, bits in all_ch[start_idx:]:
                if t > req_end:
                    hit_end = True
                    break
                if len(changes) >= cap:
                    truncated = True
                    break
                changes.append([t, bits])
                last_t = t
            cov_end = last_t if truncated else (req_end if hit_end else 1000)
            out.append({
                "idcode": i,
                "covered_start": req_start,
                "covered_end": max(cov_end, req_start),
                "truncated": truncated,
                "changes": changes,
            })
        print(PREFIX + json.dumps({"ok": True, "signals": out}), flush=True)
    elif op == "close":
        print(PREFIX + json.dumps({"ok": True}), flush=True)
        break
"#;
    fs::write(&bridge_path, script).unwrap();
    let mut perms = fs::metadata(&bridge_path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&bridge_path, perms).unwrap();

    let wave = WaveEngine::open_with_bridge(&fake_fsdb, Some(&bridge_path))
        .expect("open compact fsdb");
    assert_eq!(wave.total_signal_count(), 3);
    assert_eq!(wave.loaded_signal_count(), 0);
    assert_eq!(wave.fsdb_load_request_count(), 0);

    let scopes = wave.all_scopes_flat();
    assert_eq!(scopes.len(), 2);
    assert_eq!(scopes[1].full_path, "tb.u_core");
    assert_eq!(scopes[1].depth, 1);
    let cnt_meta = wave.resolve_signal("cnt").unwrap();
    assert_eq!(cnt_meta.full_path, "tb.u_core.cnt");
    assert_eq!(cnt_meta.width, 8);
    assert_eq!(cnt_meta.display_name, "cnt[7:0]");

    let mut state = AppState::new(
        wave,
        RtlIndex::empty(),
        SimLog::empty(),
        fake_fsdb.clone(),
        None,
        None,
        "127.0.0.1:8081".to_string(),
        None,
    );
    assert!(state.watched.is_empty());
    assert_eq!(state.wave.fsdb_load_request_count(), 0);

    // 1. Add cnt and flag on initial zoomed-out viewport [0..1000]
    state.add_watched_signal("cnt", Some(Radix::Dec), false).unwrap();
    state.add_watched_signal("flag", Some(Radix::Bin), false).unwrap();
    let reqs_after_add = state.wave.fsdb_load_request_count();
    assert_eq!(reqs_after_add, 2);

    // 2. Redrawing zoomed-out viewport [0..1000] repeatedly must NOT thrash bridge!
    let backend = TestBackend::new(120, 32);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| ui::draw(f, &mut state)).unwrap();
    terminal.draw(|f| ui::draw(f, &mut state)).unwrap();
    assert_eq!(
        state.wave.fsdb_load_request_count(),
        reqs_after_add,
        "redrawing same zoomed-out viewport must hit cache"
    );

    // 3. Scrubbing inside loaded window [0..180] hits cache with ZERO bridge calls
    for t in [10u64, 50, 100, 150] {
        let v = state.wave.get_value_at("cnt", t, Radix::Dec).unwrap();
        assert_eq!(v.formatted, format!("{}", t / 10));
    }
    assert_eq!(state.wave.fsdb_load_request_count(), reqs_after_add);

    // 4. Jump far outside cached window to T=720 (viewport [700..780]): triggers ONE refill
    state.jump_time(720, Some(80));
    terminal.draw(|f| ui::draw(f, &mut state)).unwrap();
    let reqs_after_jump = state.wave.fsdb_load_request_count();
    assert_eq!(reqs_after_jump, reqs_after_add + 1);
    let cnt_720 = state.wave.get_value_at("cnt", 720, Radix::Dec).unwrap();
    assert_eq!(cnt_720.formatted, "72");
    let flag_720 = state.wave.get_value_at("flag", 720, Radix::Bin).unwrap();
    assert_eq!(flag_720.formatted, "1");
    // Scrubbing around 720..800 hits cache with ZERO extra bridge calls
    for t in [730u64, 750, 780] {
        let v = state.wave.get_value_at("cnt", t, Radix::Dec).unwrap();
        assert_eq!(v.formatted, format!("{}", t / 10));
    }
    assert_eq!(state.wave.fsdb_load_request_count(), reqs_after_jump);

    // 5. Jump backward to T=20: automatically shifts window back and returns exact value
    let cnt_20 = state.wave.get_value_at("cnt", 20, Radix::Dec).unwrap();
    assert_eq!(cnt_20.formatted, "2");
    assert_eq!(state.wave.fsdb_load_request_count(), reqs_after_jump + 1);

    drop(state);
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn uvm_large_hierarchy_collapsible_tree_uvm_toggle_and_o1_signals() {
    use lazy_wave::state::ScopeFilterMode;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let tmp_dir = std::env::temp_dir().join(format!(
        "lazy_wave_uvm_hier_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();

    let bridge_path = tmp_dir.join("mock_uvm_bridge.py");
    let fake_fsdb = tmp_dir.join("uvm_soc.fsdb");
    fs::write(&fake_fsdb, b"MOCK_UVM_FSDB").unwrap();

    // Build a realistic UVM hierarchy with >25 scopes: uvm_pkg + tb.{uvm_test_top (40 children), u_dut.{u_core}}
    let script = r#"#!/usr/bin/env python3
import json, sys

PREFIX = "@@LW_JSON@@"
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    req = json.loads(raw)
    op = req.get("op")
    if op == "open":
        scopes_c = [
            [-1, "uvm_pkg", 1, 2],      # idx 0 (UVM package root)
            [0, "uvm_root", 1, 0],      # idx 1
            [0, "uvm_factory", 1, 0],   # idx 2
            [-1, "tb", 1, 2],           # idx 3 (primary TB root)
            [3, "uvm_test_top", 0, 40], # idx 4 (huge UVM subtree!)
        ]
        vars_c = [
            [1, 0, "uvm_ver", 31, 0],
            [2, 3, "tb_clk", 0, 0],
        ]
        next_id = 3
        for k in range(40):
            sidx = len(scopes_c)
            scopes_c.append([4, f"u_agent_{k}", 1, 0])
            vars_c.append([next_id, sidx, f"mon_val_{k}", 7, 0])
            next_id += 1
        dut_idx = len(scopes_c)
        scopes_c.append([3, "u_dut", 1, 1])
        vars_c.append([next_id, dut_idx, "dut_rst_n", 0, 0])
        next_id += 1
        core_idx = len(scopes_c)
        scopes_c.append([dut_idx, "u_core", 2, 0])
        vars_c.append([next_id, core_idx, "pc", 31, 0])
        next_id += 1
        vars_c.append([next_id, core_idx, "valid", 0, 0])
        print(PREFIX + json.dumps({
            "ok": True,
            "timescale": "1ns",
            "min_time": 0,
            "max_time": 100,
            "scopes_c": scopes_c,
            "vars_c": vars_c,
        }), flush=True)
    elif op == "close":
        print(PREFIX + '{"ok":true}', flush=True)
        break
"#;
    fs::write(&bridge_path, script).unwrap();
    let mut perms = fs::metadata(&bridge_path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&bridge_path, perms).unwrap();

    let wave = WaveEngine::open_with_bridge(&fake_fsdb, Some(&bridge_path)).unwrap();
    let mut state = AppState::new(
        wave,
        RtlIndex::empty(),
        SimLog::empty(),
        fake_fsdb.clone(),
        None,
        None,
        "127.0.0.1:8081".to_string(),
        None,
    );

    // Total scopes = 47; UVM/pkg scopes are hidden by default (`No-UVM`) and tree starts collapsed:
    //   ▾ tb, ▸ u_dut
    assert_eq!(state.scopes.len(), 47);
    assert!(state.hide_uvm_scopes);
    assert_eq!(state.visible_scope_count(), 2);
    assert_eq!(state.visible_scope_at(0).unwrap().full_path, "tb");
    assert_eq!(state.visible_scope_at(1).unwrap().full_path, "tb.u_dut");

    // Render [2] Hierarchy and verify `No-UVM` badge and `▸` / `▾` icons out of the box
    let backend = TestBackend::new(130, 32);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| ui::draw(f, &mut state)).unwrap();
    let buf = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..32 {
        for x in 0..130 {
            screen.push_str(buf[(x, y)].symbol());
        }
        screen.push('\n');
    }
    assert!(screen.contains("No-UVM"), "expected No-UVM badge in:\n{screen}");
    assert!(screen.contains("▸ u_dut"), "expected collapsed icon on u_dut in:\n{screen}");

    // Expand tb.u_dut -> reveals tb.u_dut.u_core (now 3 visible rows)
    state.selected_scope_idx = 1;
    assert!(state.expand_selected_scope());
    assert_eq!(state.visible_scope_count(), 3);
    assert_eq!(state.visible_scope_at(2).unwrap().full_path, "tb.u_dut.u_core");

    // Refresh signals on u_core via O(1) scope_to_vars index
    state.selected_scope_idx = 2;
    state.refresh_scope_signals();
    assert_eq!(state.scope_signals.len(), 2);
    assert!(state.scope_signals.iter().any(|s| s.name == "pc" && s.width == 32));

    // Collapse/jump parent from leaf u_core -> jumps up to tb.u_dut, then collapses tb.u_dut
    assert!(state.collapse_or_jump_parent_scope());
    assert_eq!(state.visible_scope_at(state.selected_scope_idx).unwrap().full_path, "tb.u_dut");
    assert!(state.collapse_or_jump_parent_scope());
    assert_eq!(state.visible_scope_count(), 2);

    // Toggle `u` to reveal UVM scopes (still collapsed to 1 line each: 4 total rows)
    assert!(!state.toggle_hide_uvm_scopes());
    assert_eq!(state.visible_scope_count(), 4);
    assert_eq!(state.visible_scope_at(0).unwrap().full_path, "uvm_pkg");
    assert_eq!(state.visible_scope_at(2).unwrap().full_path, "tb.uvm_test_top");

    // Test `!uvm` exclusion filter when UVM scopes are visible
    state.set_scope_filter("!uvm".to_string(), ScopeFilterMode::Instance);
    let vis = state.visible_scopes();
    assert!(vis.iter().all(|s| !s.full_path.contains("uvm")));
    assert!(vis.iter().any(|s| s.full_path == "tb.u_dut.u_core"));

    drop(state);
    let _ = fs::remove_dir_all(&tmp_dir);
}
