# lazy-wave

A keyboard-driven, `lazygit`-style terminal user interface (TUI) for RTL & Design Verification (DV) waveform debugging written in Rust on top of **`wellen`**, featuring an embedded **Model Context Protocol (MCP)** server for live human–AI co-debugging with **Antigravity CLI (`agy`)**.

Instead of dumping huge raw VCD logs into an LLM chat or switching back and forth between heavy GUI viewers and a terminal, `lazy-wave` owns a single `wellen` waveform session (plus optional RTL source & simulation log context) and serves both the human verification engineer (via Ratatui) and `agy` (via Streamable HTTP MCP) simultaneously. Every signal pin, timestamp jump, transition search, time marker, and inline annotation made by `agy` renders live inside your TUI.

---

## Core Architecture

```text
                    ┌─────────────────────────────┐
                    │   Antigravity CLI (agy)     │
                    └──────────────┬──────────────┘
                                   │ MCP (Streamable HTTP)
                                   │ http://127.0.0.1:8081/mcp
                                   ▼
┌───────────────────┐    ┌─────────────────────────┐    ┌───────────────────────┐
│  Ratatui TUI      │◄──►│  Shared AppState &      │◄──►│  Wellen Wave Engine   │
│  (Keyboard Input) │    │  Control Baton Mutex    │    │  (VCD / FST / GHW)    │
└───────────────────┘    └────────────┬────────────┘    └───────────────────────┘
                                      │
                         ┌────────────▼────────────┐
                         │ RTL Source & Sim Log    │
                         │ (SV/Verilog + UVM Log)  │
                         └─────────────────────────┘
```

### Design Principles
1. **Single Shared Session:** Both keyboard navigation and MCP tool calls operate on the same `Arc<RwLock<AppState>>` and shared `wellen` waveform index.
2. **Explicit Control Baton (`USER` vs. `AI`) & `Follow-AI`:** Active border colors and the footer badge clearly indicate whether the human engineer or `agy` is driving inspection. With `Follow-AI: ON`, waveform cursor jumps, zooms, and signal pins from `agy` update live on screen; pressing `Esc` immediately cancels active AI searches and reclaims `BATON: USER`.
3. **Two-Stage Lazy Loading & Event-Compressed MCP Queries:** Powered by `wellen`, only the hierarchy header is loaded at startup and signal value data is decompressed on demand. MCP tools never dump raw picosecond-by-picosecond waveforms — they return compact, event-compressed transitions, snapshots, and condition matches.
4. **Read-Only Safety by Default (Gated Simulation Actions):** Waveform inspection, transition search, and UI annotations are non-destructive and execute immediately while streaming to `[5] Agent Feed`; optional external commands (such as re-running a simulation with `--rerun-cmd`) block on an interactive `[y] Approve / [n] Deny` modal in the TUI.

---

## Tech Stack

| Layer | Crate / Tool | Purpose |
| :--- | :--- | :--- |
| **Waveform Engine** | `wellen` + `fsdb-bridge` | Pure-Rust lazy reader for **FST**, **VCD**, **GHW** + optional Synopsys `libnffr` C++ bridge for native **FSDB** (4-state `0/1/X/Z`) |
| **TUI & Terminal** | `ratatui`, `crossterm` | Immediate-mode layout, Unicode waveform & bus rendering, async key stream |
| **Async Runtime** | `tokio`, `futures`, `tokio-util` | Multiplexing keyboard input, background signal loading, search cancellation, and MCP requests |
| **CLI Parsing** | `clap` | Waveform path (`.fst`/`.vcd`/`.ghw`), `--rtl-dir`, `--log`, `--mcp-addr`, and optional `--rerun-cmd` |
| **MCP Server** | `rmcp`, `axum`, `schemars` | Embedded Streamable HTTP MCP server with macro-derived JSON schemas |
| **Syntax & RTL Search** | `syntect`, `regex` | Cached SystemVerilog/Verilog syntax highlighting and signal driver/reference lookup |

---

## Repository Structure

```text
lazy-wave/
├── Cargo.toml
├── README.md
├── examples/
│   ├── axi_fifo_bug.sv     # Realistic RTL bug demo (e.g. handshake deadlock / X-prop)
│   ├── axi_fifo_bug.vcd    # Sample simulation dump (or generated .fst/.vcd)
│   └── sim.log             # Matching simulation / UVM error log with timestamps
├── src/
│   ├── lib.rs              # Module exports for integration testing
│   ├── main.rs             # CLI args, panic-safe terminal lifecycle, tokio::select! loop
│   ├── state.rs            # AppState, ControlBaton, viewport (T, zoom), watched signals, markers, AI notes
│   ├── wave.rs             # Wellen wrapper: lazy signal loader, 4-state formatting, event/condition search
│   ├── rtl.rs              # RTL file indexing, syntect cache, signal driver/load lookup
│   ├── simlog.rs           # Simulation / UVM log parser extracting timestamped errors & warnings
│   ├── mcp.rs              # rmcp Streamable HTTP tool router, Follow-AI sync, gated approval bridge
│   ├── modal.rs            # Popups: signal search, jump-to-time, condition finder, approval, '?' help
│   └── ui.rs               # 35/65 Ratatui layout: 5 accordion panels + Unicode waveform + RTL/Log sub-pane
└── tests/
    └── e2e.rs              # Automated wellen query, transition search, MCP HTTP, and TUI render tests
```

---

## TUI Layout Specification

The layout follows a `lazygit`-style **asymmetric two-column split** (~35% left accordion sidebar, ~65% right dynamic waveform & RTL pane) above a 1-line status and Control Baton bar.

```text
┌───────────────────────────┬────────────────────────────────────────────────────┐
│ [1] Session & Baton       │ [0] Waveform: T=1420ns  [1360ns..1520ns] [Follow:ON]│
│ axi_fifo.fst • 1ns        │ clk          ▁▛▜▁▛▜▁▛▜▁▛▜▁│▛▜▁▛▜▁▛▜▁▛▜▁▛▜▁▛▜▁▛▜▁▛▜▁ │
├───────────────────────────┤ awvalid      ▁▁▁▁▁▁▁▁▁▁▁▁▁│▛▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀ │
│ [2] Hierarchy & Sim Log   │ awready      ▀▀▀▀▀▀▀▀▀▀▀▀▀│▜▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁ │
│ > tb.u_dut.u_fifo (18 sig)│ wdata[31:0]  ══╡0000╞═╡A5A│5╞═════════╡XXXX╞══════ │
╞═══════════════════════════╡ wr_ptr[3:0]  ══╡0x6╞══╡0x7│╞══╡0x8╞═══╡0x8╞═══════ │
│ [3] Signals─Radix─Diffs   │              ↳ // [agy] @1420ns: full flag stuck   │
│ > clk          = 1        │                           high after wrap-around   │
│ * awvalid      = 1        ├────────────────────────────────────────────────────┤
│ * awready      = 0        │ [RTL Source: axi_fifo.sv:64] | Sim Log             │
│ [AI] full      = 1        │   62   always_ff @(posedge clk) begin              │
│ [AI] wr_ptr    = 4'h8     │ ->63     if (wr_en && !full) mem[wr_ptr] <= wdata; │
╞═══════════════════════════╡   64     full <= (wr_ptr + 1'b1 == rd_ptr);        │
│ [4] Markers & Triggers    │                                                    │
│ ● T=1420ns ◆[AI] T=1480ns │                                                    │
├───────────────────────────┤                                                    │
│ [5] AI Co-Pilot & Feed    │                                                    │
│ 2 hypotheses • 6 MCP calls│                                                    │
└───────────────────────────┴────────────────────────────────────────────────────┘
 [1-5]panel [h/l]time [H/L]edge [z/Z]zoom [r]adix [m]ark [F]ollow [:]cmd │ BATON: USER
```

### Left Sidebar Panels (`[1]`–`[5]`)
Only the active sidebar panel expands vertically (`Constraint::Min(8)`); inactive panels collapse to 3-line summaries. Panels with sub-tabs switch views via `[` and `]`.

* **`[1] Session & Baton`:** Waveform filename, format (`FST`/`VCD`/`GHW`), timescale, simulation time range (`0..T_max`), current cursor `T`, MCP endpoint, and `agy`'s current investigation goal.
* **`[2] Hierarchy & Sim Log` (Tabs: `Hierarchy` | `Signals in Scope` | `Log Errors`):**
  * Browse design scopes (`top -> u_dut -> u_fifo`), inspect signals inside a scope (`Space` adds to watchlist), or jump straight to timestamped `UVM_ERROR` / `ASSERT` entries parsed from `--log`.
* **`[3] Signals & Values` (Tabs: `Watchlist` | `Changed @ T`):**
  * Active signals evaluated at cursor `T` with 4-state highlighting (`X` in red, `Z` in magenta).
  * Signals that toggled at cursor `T` are prefixed with `*` and highlighted in yellow.
  * Signals pinned by `agy` display `[AI]` (`Space` pins/keeps, `d` removes, `r` cycles radix `hex` → `bin` → `dec` → `signed` → `ascii`).
* **`[4] Markers & Triggers` (Tabs: `Markers` | `Triggers`):**
  * Saved timestamps (`●` user markers, `◆ [AI]` agent-placed markers) and saved trigger expressions (`awvalid && !awready`). Pressing `Enter` jumps cursor `T` directly to the selected marker.
* **`[5] AI Co-Pilot & Feed` (Tabs: `Agent Feed` | `Hypotheses` | `MCP Log`):**
  * `Agent Feed`: Live stream of MCP tool invocations and concise results.
  * `Hypotheses`: Ranked root-cause theories (`[TESTING]`, `[RULED OUT]`, `[CONFIRMED]`).
  * `MCP Log`: Raw MCP JSON-RPC activity for troubleshooting.

### Right Main Pane (`[0]`)
* **Top Pane — Contextual View:**
  * **Waveform View (default / when `[1]`, `[2]`, `[3]`, `[4]` focused):**
    * Renders 1-bit signals with crisp Unicode transitions (`▁`, `▀`, `▛`, `▜`, red `▒` for `X`, magenta `┄` for `Z`) and multi-bit buses with transition diamonds and inline formatted values (`══╡ 0xA5A5 ╞══`).
    * Vertical cursor line at `T`, marker ticks along the time axis, and inline virtual ghost-text annotations (`↳ // [agy] @<time>: <note>`) rendered beneath annotated signals/timestamps.
  * **AI Analysis View (when `[5]` focused):** Full root-cause write-up, cone-of-influence summary, and colorized unified diff patch for RTL fixes.
* **Bottom Sub-Pane (`o` to toggle):**
  * **`RTL Source`:** `syntect`-highlighted SystemVerilog/Verilog source centered on the driver/assignment for the selected signal (when `--rtl-dir` is provided).
  * **`Sim Log`:** Simulation / UVM log synchronized around cursor `T` (highlighting `ERROR` / `FATAL` / `WARNING` lines).

---

## Keybindings

| Key | Context | Action |
| :--- | :--- | :--- |
| `1`–`5` / `Tab` | Global | Focus & expand sidebar panel `[1]`–`[5]` / cycle panels |
| `[` / `]` | Global | Switch sub-tabs inside active sidebar panel |
| `Enter` | Hierarchy / Markers / Log | Expand scope, jump to marker/log timestamp, or focus `[0]` |
| `+` / `_` | Global | Cycle pane expansion (normal / half-screen / fullscreen) |
| `j` / `k` / `↑` / `↓` | Active List / Waveform | Move selection across signals, scopes, markers, or hypotheses |
| `h` / `l` / `←` / `→` | Global | Scrub cursor `T` backward / forward in time |
| `H` / `L` | Global | Jump cursor `T` to previous / next value transition of selected signal |
| `z` / `Z` | Global | Zoom waveform in / out around cursor `T` |
| `r` | `[3]` / Waveform | Cycle display radix (`hex` / `bin` / `dec` / `signed` / `ascii`) |
| `m` | Global | Drop a named time marker at current cursor `T` |
| `Space` / `d` | `[2]` / `[3]` / `[4]` | Add/pin signal or delete signal/marker |
| `o` | Global | Toggle bottom sub-pane (`RTL Source` / `Sim Log`) |
| `F` | Global | Toggle `Follow-AI` auto-tracking of cursor `T` & signals |
| `Esc` | Global (AI Active) | Cancel active AI query and reclaim `BATON: USER` |
| `/` | Global | Open modal to fuzzy/regex search signals across the hierarchy |
| `:` | Global | Open command prompt (jump to timestamp e.g. `1420ns`, or find condition) |
| `?` | Global | Toggle keybinding cheatsheet modal |
| `q` | Global | Quit `lazy-wave` cleanly and restore terminal state |

---

## Embedded MCP Server Specification (`agy` Integration)

The MCP server listens on Streamable HTTP (`127.0.0.1:8081/mcp` by default, configurable via `--mcp-addr`).

### Auto-Approved Tools (Read-Only & Co-Pilot UI)
| Tool | Arguments | Behavior |
| :--- | :--- | :--- |
| `wave_get_context` | *(none)* | Returns dump metadata, timescale, `T_min..T_max`, cursor `T`, watched signal values + changed flags at `T`, active markers, and nearby sim log errors in one round-trip. |
| `wave_list_scopes` | `scope?: String, max_depth?: usize` | Lists child hierarchy scopes and signal counts beneath `scope` (default top-level). |
| `wave_search_signals` | `pattern: String, scope?: String, limit?: usize` | Regex/substring search for signal paths across the hierarchy (default limit `50`). |
| `wave_add_signal` | `signal: String, radix?: String` | Lazy-loads the signal via `wellen` and pins it in `[3]` & `[0]` tagged `[AI]`. |
| `wave_remove_signal` | `signal: String` | Removes a signal from the watchlist. |
| `wave_get_values` | `signals: Vec<String>, time?: u64, radix?: String` | Evaluates 4-state (`0`/`1`/`X`/`Z`) values for the given signals at `time` (defaults to cursor `T`). |
| `wave_get_changes` | `signals: Vec<String>, start_time: u64, end_time: u64, max_events?: usize` | Returns an event-compressed timeline listing only timestamps where any listed signal changed. |
| `wave_find_transition` | `signal: String, from_time?: u64, direction?: String, match_value?: String` | Finds the next/previous transition, rising/falling edge, exact value, or first `X`/`Z` state. |
| `wave_find_condition` | `expr: String, start_time?: u64, end_time?: u64, max_matches?: usize` | Evaluates boolean/comparison expressions across signals (e.g. `awvalid == 1 && awready == 0`) and returns matching timestamp intervals. |
| `wave_jump_time` | `time: u64, window?: u64` | Moves cursor `T` (and optional zoom window), updating the TUI live when `Follow-AI: ON`. |
| `wave_set_marker` | `time: u64, label: String` | Places a `◆ [AI]` time marker in `[4]` and on the waveform timeline. |
| `wave_search_log` | `pattern: String, limit?: usize` | Searches `--log` for matching simulation/UVM log lines and extracts timestamps. |
| `wave_get_rtl` | `file: String, line: usize, radius?: usize` | Returns an RTL source snippet around `file:line` from `--rtl-dir`. |
| `wave_find_rtl_drivers` | `signal: String` | Traces elaborated drivers via Verdi NPI (`--daidir`), or searches `--rtl-dir` for `assign`/`always_ff`/`always_comb` assignments. |
| `wave_find_rtl_loads` | `signal: String` | Traces elaborated fan-out loads of `signal` across module boundaries via Verdi NPI (`--daidir`). |
| `wave_annotate_time` | `time: u64, signal?: String, note: String` | Renders inline ghost-text `↳ // [agy] @<time>: <note>` in the waveform pane. |
| `wave_log_hypothesis` | `id: String, status: String, summary: String, patch?: String` | Upserts a ranked hypothesis (`TESTING` / `RULED OUT` / `CONFIRMED`) and optional unified diff patch in `[5]`. |

### Optional Human-Gated Tools (Requires `[y]` Modal Approval)
| Tool | Arguments | Behavior |
| :--- | :--- | :--- |
| `sim_rerun` | `args?: String` | Only enabled when `--rerun-cmd` is configured; prompts user in TUI modal before re-running simulation and reloading the updated waveform dump. |

---

## Usage & Connecting `agy`

### 1. Build and Run
```bash
cargo build --release
./target/release/lazy-wave ./sim/axi_fifo.fst --rtl-dir ./rtl --log ./sim/sim.log
```
* **Built-in Live Web Canvas:** While `lazy-wave` is running (TUI or `--headless`), open **`http://127.0.0.1:8081/`** in any browser (or via `ssh -L 8081:127.0.0.1:8081 <server>`) for a 60 FPS high-DPI HTML5 Canvas waveform viewer synced live with the TUI and `agy`.

#### Native FSDB & Verdi `daidir` (KDB) Support
`lazy-wave` supports `.fsdb` dumps via the `libnffr.so` C++ bridge (`fsdb-bridge/lazy_wave_fsdb_bridge.cpp`) and compiled `simv.daidir` KDB designs via the live `pynpi` bridge (`npi-bridge/lazy_wave_npi_bridge.py`):
```bash
# 1. Build the FSDB Reader C++ bridge once
VERDI_HOME=/path/to/verdi ./fsdb-bridge/build.sh

# 2. Launch lazy-wave with native .fsdb + live Verdi KDB (--daidir)
./target/release/lazy-wave ./sim/axi_fifo.fsdb \
  --daidir ./sim/simv.daidir \
  --log ./sim/sim.log
```
* `--fsdb-bridge <path>` / `LAZY_WAVE_FSDB_BRIDGE` overrides the FSDB bridge path.
* `--npi-bridge <path>` / `LAZY_WAVE_NPI_BRIDGE` overrides the `pynpi` bridge path; `--npi-idle-secs <N>` (default `600`, `0` disables) automatically disconnects and releases the Verdi NPI license after inactivity while keeping cached hierarchy, enums, and RTL views visible.

### 2. Configure Antigravity (`agy`)
Add `lazy-wave` to **`~/.gemini/config/mcp_config.json`**:
```json
{
  "mcpServers": {
    "lazy-wave": {
      "url": "http://127.0.0.1:8081/mcp"
    }
  }
}
```

### 3. Co-Debugging Workflow
1. Launch `lazy-wave ./examples/axi_fifo_bug.vcd --rtl-dir ./examples --log ./examples/sim.log`.
2. Prompt `agy`: *"Call `wave_get_context` and `wave_search_log` to find the timeout/error timestamp, inspect the handshake signals around the failure with `wave_get_changes`, trace the RTL driver with `wave_find_rtl_drivers`, annotate the root cause on the waveform with `wave_annotate_time`, and propose a fix with `wave_log_hypothesis`."*
3. Watch `BATON: AI (agy)` activate live in the TUI as signals appear, cursor `T` jumps to the exact failing clock cycle, and `↳ // [agy]` notes render right beneath the buggy waveform transition.

---

## Implementation Milestones (Agent Build Plan)

- [ ] **Phase 1 — `wellen` Engine & Shared State (`Cargo.toml`, `src/state.rs`, `src/wave.rs`):**
  - Scaffold Rust crate with `wellen`, `ratatui`, `crossterm`, `rmcp`, `axum`, `syntect`, and `clap`.
  - Implement two-stage `wellen` loader (header hierarchy parsing + lazy on-demand signal loading), 4-state (`0`/`1`/`X`/`Z`) radix formatting (`hex`/`bin`/`dec`/`signed`/`ascii`), time-indexed value lookup, event-compressed change windows, transition search (`rising`/`falling`/`x`/`value`), and boolean condition evaluator.
  - Implement `AppState`, `ControlBaton`, viewport zoom/cursor state, markers, annotations, and hypotheses.
- [ ] **Phase 2 — RTL Source & Simulation Log Integration (`src/rtl.rs`, `src/simlog.rs`):**
  - Implement cached `syntect` RTL viewer for SystemVerilog/Verilog files in `--rtl-dir` and heuristic/regex driver & reference finder (`assign`, `<=`, `=`, port bindings).
  - Implement `--log` parser extracting timestamps and severity (`ERROR`, `FATAL`, `WARNING`, `UVM_ERROR`, `ASSERT`) for quick jump-to-error navigation.
- [ ] **Phase 3 — `lazygit`-Style Ratatui Waveform UI & Modals (`src/ui.rs`, `src/modal.rs`, `src/main.rs`):**
  - Implement the 35%/65% split, 5 accordion panels (`[1]`–`[5]`) with `[` / `]` sub-tabs, `+`/`_` pane expansion, and 1-line Control Baton footer.
  - Build the Unicode waveform renderer (1-bit clock/signal traces, multi-bit bus diamonds with inline hex/dec/bin values, red `X` / magenta `Z` styling, vertical cursor `T`, time ruler, marker ticks, and inline `↳ // [agy]` ghost annotations).
  - Implement bottom `[RTL Source | Sim Log]` sub-pane and modals (`/` signal search, `:` jump/condition prompt, `m` marker label, `?` help, `[y]/[n]` gated approval).
- [ ] **Phase 4 — Embedded `rmcp` Server (`src/mcp.rs`):**
  - Mount `StreamableHttpService` on `axum` at `--mcp-addr` (`/mcp`, default `127.0.0.1:8081`).
  - Implement all auto-approved waveform/RTL/log/annotation tools with `ControlBaton::Ai` transitions, `Follow-AI` viewport sync, `Esc` cancellation, and optional gated `sim_rerun` modal approval.
- [ ] **Phase 5 — Demo Waveform & End-to-End Verification (`examples/`, `tests/e2e.rs`):**
  - Create a self-contained RTL bug example (`examples/axi_fifo_bug.sv` + realistic multi-cycle VCD/FST dump + `examples/sim.log` with a delayed handshake/overflow bug).
  - Add unit & end-to-end integration tests verifying `wellen` FST/VCD loading, 4-state `X`/`Z` detection, condition search, live Streamable HTTP MCP tool execution, and Ratatui waveform rendering.
