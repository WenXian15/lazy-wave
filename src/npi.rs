use crate::rtl::{RtlDriverMatch, RtlSnippet};
use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use std::collections::HashMap;
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

pub const NPI_LINE_PREFIX: &str = "@@LW_NPI@@";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NpiStatus {
    Idle,
    Active,
    Error(String),
}

impl NpiStatus {
    pub fn label(&self) -> String {
        match self {
            NpiStatus::Idle => "idle (license released)".to_string(),
            NpiStatus::Active => "active".to_string(),
            NpiStatus::Error(e) => format!("error: {e}"),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct NpiOpenResp {
    ok: bool,
    error: Option<String>,
    #[serde(default)]
    top_instances: Vec<String>,
    #[serde(default)]
    scope_modules: HashMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
struct NpiMatchesResp {
    ok: bool,
    error: Option<String>,
    #[serde(default)]
    matches: Vec<RtlDriverMatch>,
}

#[derive(Debug, Clone, Deserialize)]
struct NpiTypeInfoResp {
    ok: bool,
    error: Option<String>,
    type_name: Option<String>,
    #[serde(default)]
    enum_map: HashMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
struct NpiSourceResp {
    ok: bool,
    error: Option<String>,
    snippet: Option<RtlSnippet>,
}

struct LiveProc {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Drop for LiveProc {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, r#"{{"op":"close"}}"#);
        let _ = self.stdin.flush();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct NpiClient {
    daidir: PathBuf,
    bridge_script: PathBuf,
    idle_timeout: Option<Duration>,
    proc: Option<LiveProc>,
    last_used: Instant,
    status: NpiStatus,
    top_instances: Vec<String>,
    scope_modules: HashMap<String, String>,
    driver_cache: HashMap<String, Vec<RtlDriverMatch>>,
    load_cache: HashMap<String, Vec<RtlDriverMatch>>,
    enum_cache: HashMap<String, HashMap<u128, String>>,
    type_name_cache: HashMap<String, Option<String>>,
}

impl NpiClient {
    pub fn connect<P: AsRef<Path>>(
        daidir: P,
        explicit_bridge: Option<&Path>,
        idle_secs: u64,
    ) -> Result<Self> {
        let daidir_buf = daidir.as_ref().to_path_buf();
        let bridge_script = resolve_npi_bridge(explicit_bridge)?;
        let idle_timeout = if idle_secs == 0 {
            None
        } else {
            Some(Duration::from_secs(idle_secs))
        };

        let mut client = Self {
            daidir: daidir_buf,
            bridge_script,
            idle_timeout,
            proc: None,
            last_used: Instant::now(),
            status: NpiStatus::Idle,
            top_instances: Vec::new(),
            scope_modules: HashMap::new(),
            driver_cache: HashMap::new(),
            load_cache: HashMap::new(),
            enum_cache: HashMap::new(),
            type_name_cache: HashMap::new(),
        };
        client.ensure_connected()?;
        Ok(client)
    }

    pub fn daidir(&self) -> &Path {
        &self.daidir
    }

    pub fn status(&self) -> &NpiStatus {
        &self.status
    }

    pub fn is_active(&self) -> bool {
        self.proc.is_some()
    }

    pub fn top_instances(&self) -> &[String] {
        &self.top_instances
    }

    pub fn scope_module(&self, full_scope_path: &str) -> Option<&str> {
        self.scope_modules.get(full_scope_path).map(|s| s.as_str())
    }

    pub fn disconnect_if_idle(&mut self) {
        if self.proc.is_some()
            && let Some(limit) = self.idle_timeout
            && self.last_used.elapsed() >= limit
        {
            self.disconnect();
        }
    }

    pub fn disconnect(&mut self) {
        self.proc = None;
        self.status = NpiStatus::Idle;
    }

    fn ensure_connected(&mut self) -> Result<()> {
        if self.proc.is_some() {
            self.last_used = Instant::now();
            return Ok(());
        }

        let mut cmd = build_bridge_command(&self.bridge_script);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        if let Some(py_path) = build_verdi_pythonpath() {
            cmd.env("PYTHONPATH", py_path);
        }
        if let Some(ld_path) = build_verdi_npi_ld_library_path() {
            cmd.env("LD_LIBRARY_PATH", ld_path);
        }

        let mut child = cmd.spawn().with_context(|| {
            format!(
                "failed to launch Verdi NPI bridge '{}'",
                self.bridge_script.display()
            )
        })?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("failed to open NPI bridge stdin"))?;
        let stdout_pipe = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("failed to open NPI bridge stdout"))?;
        let mut stdout = BufReader::new(stdout_pipe);

        let open_req = serde_json::json!({
            "op": "open",
            "daidir": self.daidir.to_string_lossy(),
        });
        let resp: NpiOpenResp = match send_npi_request(&mut stdin, &mut stdout, &open_req) {
            Ok(r) => r,
            Err(e) => {
                let _ = child.kill();
                self.status = NpiStatus::Error(e.to_string());
                return Err(e);
            }
        };
        if !resp.ok {
            let _ = child.kill();
            let err_msg = resp
                .error
                .unwrap_or_else(|| "unknown NPI open error".to_string());
            self.status = NpiStatus::Error(err_msg.clone());
            return Err(anyhow!(
                "Verdi NPI failed to open '{}': {err_msg}",
                self.daidir.display()
            ));
        }

        if self.scope_modules.is_empty() {
            self.scope_modules = resp.scope_modules;
            self.top_instances = resp.top_instances;
        }
        self.proc = Some(LiveProc {
            child,
            stdin,
            stdout,
        });
        self.last_used = Instant::now();
        self.status = NpiStatus::Active;
        Ok(())
    }

    pub fn get_drivers(&mut self, signal_path: &str) -> Result<Vec<RtlDriverMatch>> {
        if let Some(cached) = self.driver_cache.get(signal_path) {
            return Ok(cached.clone());
        }
        self.ensure_connected()?;
        let proc = self.proc.as_mut().unwrap();
        let req = serde_json::json!({
            "op": "get_drivers",
            "signal": signal_path,
        });
        let resp: NpiMatchesResp = send_npi_request(&mut proc.stdin, &mut proc.stdout, &req)?;
        self.last_used = Instant::now();
        if !resp.ok {
            return Err(anyhow!(
                "NPI get_drivers failed: {}",
                resp.error.unwrap_or_default()
            ));
        }
        self.driver_cache
            .insert(signal_path.to_string(), resp.matches.clone());
        Ok(resp.matches)
    }

    pub fn get_loads(&mut self, signal_path: &str) -> Result<Vec<RtlDriverMatch>> {
        if let Some(cached) = self.load_cache.get(signal_path) {
            return Ok(cached.clone());
        }
        self.ensure_connected()?;
        let proc = self.proc.as_mut().unwrap();
        let req = serde_json::json!({
            "op": "get_loads",
            "signal": signal_path,
        });
        let resp: NpiMatchesResp = send_npi_request(&mut proc.stdin, &mut proc.stdout, &req)?;
        self.last_used = Instant::now();
        if !resp.ok {
            return Err(anyhow!(
                "NPI get_loads failed: {}",
                resp.error.unwrap_or_default()
            ));
        }
        self.load_cache
            .insert(signal_path.to_string(), resp.matches.clone());
        Ok(resp.matches)
    }

    pub fn preload_type_info(&mut self, signal_path: &str) -> Result<()> {
        if self.type_name_cache.contains_key(signal_path) {
            return Ok(());
        }
        self.ensure_connected()?;
        let proc = self.proc.as_mut().unwrap();
        let req = serde_json::json!({
            "op": "get_type_info",
            "signal": signal_path,
        });
        let resp: NpiTypeInfoResp = send_npi_request(&mut proc.stdin, &mut proc.stdout, &req)?;
        self.last_used = Instant::now();
        if !resp.ok {
            return Err(anyhow!(
                "NPI get_type_info failed: {}",
                resp.error.unwrap_or_default()
            ));
        }
        self.type_name_cache
            .insert(signal_path.to_string(), resp.type_name);
        if !resp.enum_map.is_empty() {
            let mut parsed = HashMap::new();
            for (k, v) in resp.enum_map {
                if let Ok(num) = parse_u128_any(&k) {
                    parsed.insert(num, v);
                }
            }
            self.enum_cache.insert(signal_path.to_string(), parsed);
        }
        Ok(())
    }

    pub fn lookup_enum_label(&self, signal_path: &str, raw_bits: &str) -> Option<&str> {
        let map = self.enum_cache.get(signal_path)?;
        if raw_bits.contains('x') || raw_bits.contains('X') || raw_bits.contains('z') || raw_bits.contains('Z') {
            return None;
        }
        let val = u128::from_str_radix(raw_bits, 2).ok()?;
        map.get(&val).map(|s| s.as_str())
    }

    pub fn type_name(&self, signal_path: &str) -> Option<&str> {
        self.type_name_cache
            .get(signal_path)
            .and_then(|opt| opt.as_deref())
    }

    pub fn get_source(&mut self, file: &str, line: usize, radius: usize) -> Result<RtlSnippet> {
        self.ensure_connected()?;
        let proc = self.proc.as_mut().unwrap();
        let req = serde_json::json!({
            "op": "get_source",
            "file": file,
            "line": line,
            "radius": radius,
        });
        let resp: NpiSourceResp = send_npi_request(&mut proc.stdin, &mut proc.stdout, &req)?;
        self.last_used = Instant::now();
        if !resp.ok {
            return Err(anyhow!(
                "NPI get_source failed: {}",
                resp.error.unwrap_or_default()
            ));
        }
        resp.snippet
            .ok_or_else(|| anyhow!("NPI returned empty snippet for {file}:{line}"))
    }
}

fn send_npi_request<T: serde::de::DeserializeOwned>(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
    req: &serde_json::Value,
) -> Result<T> {
    let line = serde_json::to_string(req)?;
    writeln!(stdin, "{line}").context("failed to write request to NPI bridge")?;
    stdin.flush().context("failed to flush NPI bridge stdin")?;

    let mut raw = String::new();
    loop {
        raw.clear();
        let n = stdout
            .read_line(&mut raw)
            .context("failed to read response from NPI bridge")?;
        if n == 0 {
            return Err(anyhow!("Verdi NPI bridge exited unexpectedly"));
        }
        let trimmed = raw.trim();
        if let Some(json_part) = trimmed.strip_prefix(NPI_LINE_PREFIX) {
            return serde_json::from_str::<T>(json_part)
                .with_context(|| format!("invalid JSON from NPI bridge: {json_part}"));
        }
    }
}

fn build_bridge_command(script_or_bin: &Path) -> Command {
    if script_or_bin
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("py"))
    {
        let py = env::var("LAZY_WAVE_PYTHON").unwrap_or_else(|_| "python3".to_string());
        let mut c = Command::new(py);
        c.arg(script_or_bin);
        c
    } else {
        Command::new(script_or_bin)
    }
}

pub fn resolve_npi_bridge(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = explicit {
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
        return Err(anyhow!(
            "configured --npi-bridge not found: {}",
            p.display()
        ));
    }

    if let Ok(env_p) = env::var("LAZY_WAVE_NPI_BRIDGE") {
        let p = PathBuf::from(env_p);
        if p.is_file() {
            return Ok(p);
        }
    }

    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for cand in [
            dir.join("lazy-wave-npi-bridge"),
            dir.join("lazy_wave_npi_bridge.py"),
            dir.join("npi-bridge").join("lazy_wave_npi_bridge.py"),
        ] {
            if cand.is_file() {
                return Ok(cand);
            }
        }
    }

    let local = PathBuf::from("npi-bridge/lazy_wave_npi_bridge.py");
    if local.is_file() {
        return Ok(local);
    }

    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            for name in ["lazy-wave-npi-bridge", "lazy_wave_npi_bridge.py"] {
                let cand = dir.join(name);
                if cand.is_file() {
                    return Ok(cand);
                }
            }
        }
    }

    Err(anyhow!(
        "Verdi NPI bridge 'npi-bridge/lazy_wave_npi_bridge.py' not found. Pass `--npi-bridge <path>` or set `LAZY_WAVE_NPI_BRIDGE`."
    ))
}

fn build_verdi_pythonpath() -> Option<String> {
    let mut dirs = Vec::new();
    for var in ["VERDI_HOME", "NOVAS_HOME", "NPI_HOME"] {
        if let Ok(root) = env::var(var) {
            let root = PathBuf::from(root);
            for sub in ["share/NPI/python", "share/NPI/python3"] {
                let d = root.join(sub);
                if d.is_dir() {
                    dirs.push(d.to_string_lossy().to_string());
                }
            }
        }
    }
    if dirs.is_empty() {
        return None;
    }
    let existing = env::var("PYTHONPATH").unwrap_or_default();
    if !existing.is_empty() {
        dirs.push(existing);
    }
    Some(dirs.join(":"))
}

fn build_verdi_npi_ld_library_path() -> Option<String> {
    let mut dirs = Vec::new();
    for var in ["VERDI_HOME", "NOVAS_HOME", "NPI_HOME"] {
        if let Ok(root) = env::var(var) {
            let root = PathBuf::from(root);
            for sub in [
                "share/NPI/lib/LINUX64",
                "share/NPI/lib/linux64",
                "share/FsdbReader/LINUX64",
                "share/FsdbReader/linux64",
                "platform/LINUX64/bin",
            ] {
                let d = root.join(sub);
                if d.is_dir() {
                    dirs.push(d.to_string_lossy().to_string());
                }
            }
        }
    }
    if dirs.is_empty() {
        return None;
    }
    let existing = env::var("LD_LIBRARY_PATH").unwrap_or_default();
    if !existing.is_empty() {
        dirs.push(existing);
    }
    Some(dirs.join(":"))
}

fn parse_u128_any(s: &str) -> Result<u128> {
    let t = s.trim().to_ascii_lowercase();
    if let Some(h) = t.strip_prefix("0x") {
        Ok(u128::from_str_radix(h, 16)?)
    } else if let Some(b) = t.strip_prefix("0b") {
        Ok(u128::from_str_radix(b, 2)?)
    } else {
        Ok(t.parse::<u128>()?)
    }
}
