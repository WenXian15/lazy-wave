use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub const BRIDGE_LINE_PREFIX: &str = "@@LW_JSON@@";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsdbScopeEntry {
    pub full_path: String,
    pub name: String,
    pub depth: usize,
    pub signal_count: usize,
    pub child_scope_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsdbVarEntry {
    pub idcode: u64,
    pub full_path: String,
    pub name: String,
    pub display_name: String,
    pub scope: String,
    pub width: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FsdbOpenResponse {
    pub ok: bool,
    pub error: Option<String>,
    #[serde(default)]
    pub timescale: String,
    #[serde(default)]
    pub time_unit: String,
    #[serde(default)]
    pub min_time: u64,
    #[serde(default)]
    pub max_time: u64,
    #[serde(default)]
    pub scopes: Vec<FsdbScopeEntry>,
    #[serde(default)]
    pub vars: Vec<FsdbVarEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FsdbSignalData {
    pub idcode: u64,
    /// Ordered list of (timestamp, 4-state bitstring) transitions.
    pub changes: Vec<(u64, String)>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FsdbLoadResponse {
    pub ok: bool,
    pub error: Option<String>,
    #[serde(default)]
    pub signals: Vec<FsdbSignalData>,
}

pub struct FsdbBackend {
    path: PathBuf,
    bridge_bin: PathBuf,
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    timescale: String,
    time_unit: String,
    min_time: u64,
    max_time: u64,
    scopes: Vec<FsdbScopeEntry>,
    vars: Vec<FsdbVarEntry>,
    path_to_idx: HashMap<String, usize>,
    loaded: HashMap<u64, Vec<(u64, String)>>,
}

impl FsdbBackend {
    pub fn open<P: AsRef<Path>>(path: P, explicit_bridge: Option<&Path>) -> Result<Self> {
        let path_buf = path.as_ref().to_path_buf();
        let bridge_bin = resolve_bridge_binary(explicit_bridge)?;

        let mut cmd = Command::new(&bridge_bin);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        if let Some(ld_path) = build_verdi_ld_library_path() {
            cmd.env("LD_LIBRARY_PATH", ld_path);
        }

        let mut child = cmd.spawn().with_context(|| {
            format!(
                "failed to launch FSDB bridge '{}'",
                bridge_bin.display()
            )
        })?;

        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("failed to open FSDB bridge stdin"))?;
        let stdout_pipe = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("failed to open FSDB bridge stdout"))?;
        let mut stdout = BufReader::new(stdout_pipe);

        let open_req = serde_json::json!({
            "op": "open",
            "path": path_buf.to_string_lossy(),
        });
        let resp: FsdbOpenResponse = send_request(&mut stdin, &mut stdout, &open_req)?;
        if !resp.ok {
            let _ = child.kill();
            return Err(anyhow!(
                "FSDB bridge failed to open '{}': {}",
                path_buf.display(),
                resp.error.unwrap_or_else(|| "unknown error".to_string())
            ));
        }

        let mut path_to_idx = HashMap::with_capacity(resp.vars.len());
        for (i, v) in resp.vars.iter().enumerate() {
            path_to_idx.insert(v.full_path.clone(), i);
        }

        let timescale = if resp.timescale.is_empty() {
            "1ns".to_string()
        } else {
            resp.timescale
        };
        let time_unit = if resp.time_unit.is_empty() {
            infer_unit_from_timescale(&timescale).to_string()
        } else {
            resp.time_unit
        };

        Ok(Self {
            path: path_buf,
            bridge_bin,
            child,
            stdin,
            stdout,
            timescale,
            time_unit,
            min_time: resp.min_time,
            max_time: resp.max_time,
            scopes: resp.scopes,
            vars: resp.vars,
            path_to_idx,
            loaded: HashMap::new(),
        })
    }

    pub fn reload(&mut self) -> Result<()> {
        let prev_paths: Vec<String> = self
            .vars
            .iter()
            .filter(|v| self.loaded.contains_key(&v.idcode))
            .map(|v| v.full_path.clone())
            .collect();
        let fresh = Self::open(&self.path, Some(&self.bridge_bin))?;
        *self = fresh;
        let ids: Vec<u64> = prev_paths
            .iter()
            .filter_map(|p| self.path_to_idx.get(p).map(|&i| self.vars[i].idcode))
            .collect();
        if !ids.is_empty() {
            self.load_idcodes(&ids)?;
        }
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn timescale_str(&self) -> &str {
        &self.timescale
    }

    pub fn time_unit_suffix(&self) -> &str {
        &self.time_unit
    }

    pub fn time_range(&self) -> (u64, u64) {
        (self.min_time, self.max_time)
    }

    pub fn scopes(&self) -> &[FsdbScopeEntry] {
        &self.scopes
    }

    pub fn vars(&self) -> &[FsdbVarEntry] {
        &self.vars
    }

    pub fn path_to_idx(&self) -> &HashMap<String, usize> {
        &self.path_to_idx
    }

    pub fn loaded_count(&self) -> usize {
        self.loaded.len()
    }

    pub fn load_idcodes(&mut self, idcodes: &[u64]) -> Result<()> {
        let missing: Vec<u64> = idcodes
            .iter()
            .copied()
            .filter(|id| !self.loaded.contains_key(id))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let req = serde_json::json!({
            "op": "load_signals",
            "idcodes": missing,
        });
        let resp: FsdbLoadResponse = send_request(&mut self.stdin, &mut self.stdout, &req)?;
        if !resp.ok {
            return Err(anyhow!(
                "FSDB bridge load_signals failed: {}",
                resp.error.unwrap_or_else(|| "unknown error".to_string())
            ));
        }
        for sig in resp.signals {
            // Collapse same-timestamp delta cycles keeping final value
            let mut normalized: Vec<(u64, String)> = Vec::with_capacity(sig.changes.len());
            for (t, bits) in sig.changes {
                if let Some(last) = normalized.last_mut()
                    && last.0 == t
                {
                    last.1 = bits;
                    continue;
                }
                normalized.push((t, bits));
            }
            self.loaded.insert(sig.idcode, normalized);
        }
        for id in missing {
            self.loaded.entry(id).or_default();
        }
        Ok(())
    }

    pub fn get_changes_vec(&self, idcode: u64) -> Option<&[(u64, String)]> {
        self.loaded.get(&idcode).map(|v| v.as_slice())
    }
}

impl Drop for FsdbBackend {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, r#"{{"op":"close"}}"#);
        let _ = self.stdin.flush();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn send_request<T: serde::de::DeserializeOwned>(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
    req: &serde_json::Value,
) -> Result<T> {
    let line = serde_json::to_string(req)?;
    writeln!(stdin, "{line}").context("failed to write request to FSDB bridge")?;
    stdin.flush().context("failed to flush FSDB bridge stdin")?;

    // Ignore any non-protocol chatter (e.g. Synopsys libnffr license banner) on stdout
    let mut raw_line = String::new();
    loop {
        raw_line.clear();
        let n = stdout
            .read_line(&mut raw_line)
            .context("failed to read response from FSDB bridge")?;
        if n == 0 {
            return Err(anyhow!(
                "FSDB bridge exited unexpectedly before responding"
            ));
        }
        let trimmed = raw_line.trim();
        if let Some(json_part) = trimmed.strip_prefix(BRIDGE_LINE_PREFIX) {
            return serde_json::from_str::<T>(json_part).with_context(|| {
                format!("invalid JSON from FSDB bridge: {json_part}")
            });
        }
    }
}

pub fn resolve_bridge_binary(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = explicit {
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
        return Err(anyhow!(
            "configured --fsdb-bridge binary not found: {}",
            p.display()
        ));
    }

    if let Ok(env_p) = env::var("LAZY_WAVE_FSDB_BRIDGE") {
        let p = PathBuf::from(env_p);
        if p.is_file() {
            return Ok(p);
        }
    }

    // Check sibling next to current executable
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("lazy-wave-fsdb-bridge");
        if sibling.is_file() {
            return Ok(sibling);
        }
    }

    // Check repo-local build output
    let local = PathBuf::from("fsdb-bridge/lazy-wave-fsdb-bridge");
    if local.is_file() {
        return Ok(local);
    }

    // Check PATH
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("lazy-wave-fsdb-bridge");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    Err(anyhow!(
        "FSDB bridge binary 'lazy-wave-fsdb-bridge' not found. Build it on a machine with Verdi/Novas via `./fsdb-bridge/build.sh` (with $VERDI_HOME or $NOVAS_HOME set), or pass `--fsdb-bridge <path>` / `LAZY_WAVE_FSDB_BRIDGE`."
    ))
}

fn build_verdi_ld_library_path() -> Option<String> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for var in ["VERDI_HOME", "NOVAS_HOME", "FSDB_READER_HOME"] {
        if let Ok(root) = env::var(var) {
            let root = PathBuf::from(root);
            for sub in [
                "share/FsdbReader/LINUX64",
                "share/FsdbReader/linux64",
                "share/PLI/VCS/LINUX64",
                "share/PLI/VCS/linux64",
                "platform/LINUX64/bin",
            ] {
                let d = root.join(sub);
                if d.is_dir() {
                    dirs.push(d);
                }
            }
        }
    }
    if dirs.is_empty() {
        return None;
    }
    let existing = env::var("LD_LIBRARY_PATH").unwrap_or_default();
    let mut joined: Vec<String> = dirs
        .into_iter()
        .map(|d| d.to_string_lossy().to_string())
        .collect();
    if !existing.is_empty() {
        joined.push(existing);
    }
    Some(joined.join(":"))
}

fn infer_unit_from_timescale(ts: &str) -> &'static str {
    let lower = ts.to_ascii_lowercase();
    for unit in ["zs", "as", "fs", "ps", "ns", "us", "ms"] {
        if lower.ends_with(unit) {
            return unit;
        }
    }
    if lower.ends_with('s') {
        "s"
    } else {
        "ns"
    }
}
