//! Local subscription CLI discovery, read-only headless invocation, and connectivity probing
//! for Claude Code (`claude`), Codex CLI (`codex`), and Antigravity CLI (`agy`).

use crate::{
    config::{AiProfile, AiProviderKind},
    extract_json_value, AiProvider, ProbeReport, StructuredRequest,
};
use rove_base::{Cancellation, Error, Result};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};

/// Default timeout for CLI connectivity probes (milliseconds).
pub const DEFAULT_CLI_PROBE_TIMEOUT_MS: u64 = 15_000;
/// Timeout budget for metadata commands (`--version`, `auth status`).
///
/// Windows `.ps1` shims launch PowerShell + Node.js, which can exceed 5 s on cold or busy hosts.
pub const DEFAULT_CLI_META_TIMEOUT_MS: u64 = 10_000;
/// Maximum stdout/stderr bytes captured per child process (4 MiB safety cap).
const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
/// Poll interval when waiting on a child process for cancellation/timeout.
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Minimal prompt used for CLI connectivity probes.
///
/// Intentionally avoids shell metacharacters and double quotes so it safely passes through
/// Windows `.cmd` / `.bat` / `.ps1` wrappers as well as direct `.exe` invocations.
pub const CLI_PROBE_PROMPT: &str =
    "Respond with a single JSON object containing key ok set to boolean true and no other text.";

static TEMP_PROMPT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Windows process creation flag to suppress console windows when launching CLIs from the GUI.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;

/// Auto-discovers the executable path for a local CLI provider on Windows (and Unix fallback).
///
/// Searches `PATH` first, then well-known user installation locations:
/// - `claude`: `%USERPROFILE%\.local\bin\claude.exe`, `%APPDATA%\npm\claude.{cmd,ps1,exe}`
/// - `codex`: `%APPDATA%\npm\codex.{cmd,ps1,exe}`, `%USERPROFILE%\.local\bin\codex.exe`
/// - `agy`: `%USERPROFILE%\.local\bin\agy.{exe,cmd}`, `%LOCALAPPDATA%\Programs\Antigravity\bin\agy.{exe,cmd}`, `%APPDATA%\npm\agy.{cmd,ps1,exe}`
pub fn discover_cli(kind: AiProviderKind) -> Option<PathBuf> {
    discover_cli_with_env(kind, |key| std::env::var_os(key))
}

/// Injectable-environment variant of [`discover_cli`] for deterministic unit tests.
pub fn discover_cli_with_env(
    kind: AiProviderKind,
    env: impl Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    let stem = kind.cli_binary_name()?;
    if let Some(found) = find_in_path(stem, &env) {
        return Some(found);
    }
    well_known_candidates(kind, &env)
        .into_iter()
        .find(|candidate| candidate.is_file())
}

/// Resolves the executable for `kind`, honoring an explicit `override_path` if provided.
///
/// When `override_path` is explicitly provided and cannot be found, returns `None` instead of
/// silently falling back to auto-discovery so misconfigured custom paths are surfaced clearly.
pub fn resolve_cli_path(kind: AiProviderKind, override_path: Option<&str>) -> Option<PathBuf> {
    resolve_cli_path_with_env(kind, override_path, |key| std::env::var_os(key))
}

/// Injectable-environment variant of [`resolve_cli_path`].
pub fn resolve_cli_path_with_env(
    kind: AiProviderKind,
    override_path: Option<&str>,
    env: impl Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    if let Some(raw) = override_path.map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = PathBuf::from(raw);
        if candidate.is_file() {
            return Some(candidate);
        }
        // Check Windows wrapper extensions if user supplied a path without extension.
        if candidate.extension().is_none() {
            for ext in windows_extensions(&env) {
                let mut with_ext = candidate.as_os_str().to_os_string();
                with_ext.push(&ext);
                let path = PathBuf::from(with_ext);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
        // If override looks like a bare command name (no path separators), search PATH.
        if !raw.contains(['\\', '/', ':']) {
            return find_in_path(raw, &env);
        }
        return None;
    }
    discover_cli_with_env(kind, env)
}

fn windows_extensions(env: &impl Fn(&str) -> Option<OsString>) -> Vec<String> {
    let mut exts = vec![
        ".exe".to_string(),
        ".cmd".to_string(),
        ".bat".to_string(),
        ".ps1".to_string(),
    ];
    if let Some(pathext) = env("PATHEXT") {
        for item in pathext.to_string_lossy().split(';') {
            let trimmed = item.trim();
            if trimmed.is_empty() {
                continue;
            }
            let normalized = if trimmed.starts_with('.') {
                trimmed.to_ascii_lowercase()
            } else {
                format!(".{}", trimmed.to_ascii_lowercase())
            };
            if !exts.iter().any(|e| e.eq_ignore_ascii_case(&normalized)) {
                exts.push(normalized);
            }
        }
    }
    exts
}

fn find_in_path(name: &str, env: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let path_var = env("PATH")?;
    let has_ext = Path::new(name).extension().is_some();
    let exts = windows_extensions(env);

    for dir in std::env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if has_ext {
            let direct = dir.join(name);
            if direct.is_file() {
                return Some(direct);
            }
            continue;
        }
        // Prioritize real Windows executables/wrappers (.exe/.cmd/.bat/.ps1) over bare
        // extensionless npm POSIX shims (which fail CreateProcessW on Windows).
        for ext in &exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        #[cfg(not(windows))]
        {
            let bare = dir.join(name);
            if bare.is_file() {
                return Some(bare);
            }
        }
    }
    None
}

fn well_known_candidates(
    kind: AiProviderKind,
    env: &impl Fn(&str) -> Option<OsString>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let user_profile = env("USERPROFILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let appdata = env("APPDATA").filter(|v| !v.is_empty()).map(PathBuf::from);
    let local_appdata = env("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);

    match kind {
        AiProviderKind::ClaudeCodeCli => {
            if let Some(ref home) = user_profile {
                out.push(home.join(".local").join("bin").join("claude.exe"));
                out.push(home.join(".local").join("bin").join("claude.cmd"));
            }
            if let Some(ref roaming) = appdata {
                out.push(roaming.join("npm").join("claude.cmd"));
                out.push(roaming.join("npm").join("claude.ps1"));
                out.push(roaming.join("npm").join("claude.exe"));
            }
        }
        AiProviderKind::CodexCli => {
            if let Some(ref roaming) = appdata {
                out.push(roaming.join("npm").join("codex.cmd"));
                out.push(roaming.join("npm").join("codex.ps1"));
                out.push(roaming.join("npm").join("codex.exe"));
            }
            if let Some(ref home) = user_profile {
                out.push(home.join(".local").join("bin").join("codex.exe"));
                out.push(home.join(".local").join("bin").join("codex.cmd"));
            }
        }
        AiProviderKind::AgyCli => {
            if let Some(ref home) = user_profile {
                out.push(home.join(".local").join("bin").join("agy.exe"));
                out.push(home.join(".local").join("bin").join("agy.cmd"));
            }
            if let Some(ref local) = local_appdata {
                out.push(
                    local
                        .join("Programs")
                        .join("Antigravity")
                        .join("bin")
                        .join("agy.exe"),
                );
                out.push(
                    local
                        .join("Programs")
                        .join("Antigravity")
                        .join("bin")
                        .join("agy.cmd"),
                );
            }
            if let Some(ref roaming) = appdata {
                out.push(roaming.join("npm").join("agy.cmd"));
                out.push(roaming.join("npm").join("agy.ps1"));
                out.push(roaming.join("npm").join("agy.exe"));
            }
        }
        AiProviderKind::OpenAiCompatibleApi
        | AiProviderKind::AnthropicApi
        | AiProviderKind::GeminiApi => {}
    }
    out
}

/// Builds safe read-only headless arguments for Claude Code CLI (`claude`).
///
/// Never passes `--restricted` (which breaks OAuth token refresh) and disables tools via
/// `--tools ""` so Claude cannot scan Unity `Library/` or mutate files.
pub fn build_claude_args(model: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "-p".to_string(),
        "--permission-mode".to_string(),
        "plan".to_string(),
        "--tools".to_string(),
        String::new(),
        "--output-format".to_string(),
        "json".to_string(),
        "--no-session-persistence".to_string(),
    ];
    if let Some(m) = model.map(str::trim).filter(|m| !m.is_empty()) {
        args.push("--model".to_string());
        args.push(m.to_string());
    }
    args
}

/// Builds safe read-only headless arguments for Codex CLI (`codex`).
///
/// Only passes `-m <model>` when `model` is explicitly specified so ChatGPT subscription
/// logins are never broken by unsupported hardcoded model flags.
pub fn build_codex_args(model: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "exec".to_string(),
        "--ignore-user-config".to_string(),
        "--json".to_string(),
    ];
    if let Some(m) = model.map(str::trim).filter(|m| !m.is_empty()) {
        args.push("-m".to_string());
        args.push(m.to_string());
    }
    args
}

/// Builds headless print-mode arguments for Antigravity CLI (`agy`).
pub fn build_agy_args(prompt: &str) -> Vec<String> {
    vec![
        "-p".to_string(),
        prompt.to_string(),
        "--output-format".to_string(),
        "json".to_string(),
    ]
}

/// Wrapper classification for spawning Windows executables and script shims.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WrapperKind {
    Direct,
    CmdBatch,
    PowerShell,
}

/// Determines how `executable` should be launched on the current platform.
pub fn wrapper_kind(executable: &Path) -> WrapperKind {
    let ext = executable
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("cmd" | "bat") => WrapperKind::CmdBatch,
        Some("ps1") => WrapperKind::PowerShell,
        _ => WrapperKind::Direct,
    }
}

/// Builds a [`Command`] for `executable` and `args`, handling Windows `.cmd`/`.bat`/`.ps1`
/// wrappers properly and hiding console windows.
pub fn build_command(executable: &Path, args: &[String]) -> Command {
    let mut cmd = match wrapper_kind(executable) {
        WrapperKind::Direct => {
            let mut c = Command::new(executable);
            c.args(args);
            c
        }
        WrapperKind::CmdBatch => {
            // Launch the `.cmd` / `.bat` shim directly so the standard library applies its
            // batch-file argument escaping (CVE-2024-24576 mitigation): it quotes `"` / `%`
            // safely for cmd.exe and refuses arguments it cannot escape. Wrapping the script
            // in an explicit `cmd.exe /C call ...` would bypass that mitigation and let
            // repository-derived prompt text inject shell commands.
            let mut c = Command::new(executable);
            for arg in args {
                // cmd.exe truncates command lines at raw CR/LF; normalize embedded newlines.
                if arg.contains(['\r', '\n']) {
                    let flattened = arg.replace("\r\n", " ").replace(['\r', '\n'], " ");
                    c.arg(flattened);
                } else {
                    c.arg(arg);
                }
            }
            c
        }
        WrapperKind::PowerShell => {
            let mut c = Command::new(windows_powershell_path());
            c.arg("-NoProfile")
                .arg("-NonInteractive")
                .arg("-ExecutionPolicy")
                .arg("Bypass")
                .arg("-File")
                .arg(executable);
            c.args(args);
            c
        }
    };

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    cmd
}

/// Absolute path of Windows PowerShell 5.1 (`%SystemRoot%\System32\WindowsPowerShell\v1.0`).
///
/// Never launched by bare name: the opened workspace must not be able to shadow it.
fn windows_powershell_path() -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("windir"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
}

/// Formats a [`StructuredRequest`] into a single prompt payload for CLI providers.
pub fn format_cli_prompt(req: &StructuredRequest) -> String {
    let system = req.system_prompt.trim();
    let user = req.user_prompt.trim();
    if system.is_empty() {
        user.to_string()
    } else if user.is_empty() {
        system.to_string()
    } else {
        format!("{system}\n\n{user}")
    }
}

/// Local CLI provider implementing [`AiProvider`] for `claude`, `codex`, or `agy`.
#[derive(Clone, Debug)]
pub struct CliProvider {
    profile: AiProfile,
    probe_timeout_ms: u64,
}

impl CliProvider {
    /// Creates a [`CliProvider`] for a CLI [`AiProfile`].
    pub fn new(profile: AiProfile) -> Result<Self> {
        if !profile.kind.is_cli() {
            return Err(Error::InvalidInput);
        }
        Ok(Self {
            profile,
            probe_timeout_ms: DEFAULT_CLI_PROBE_TIMEOUT_MS,
        })
    }

    /// Overrides the probe timeout (milliseconds), useful in tests.
    pub fn with_probe_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.probe_timeout_ms = timeout_ms.max(100);
        self
    }

    /// Returns the underlying profile.
    pub fn profile(&self) -> &AiProfile {
        &self.profile
    }

    fn resolve_binary(&self) -> Option<PathBuf> {
        resolve_cli_path(self.profile.kind, self.profile.explicit_cli_path())
    }

    fn missing_binary_report(&self, started: Instant) -> ProbeReport {
        let name = self.profile.kind.cli_binary_name().unwrap_or("cli");
        let resolved = self.profile.explicit_cli_path().unwrap_or(name).to_string();
        let diagnostic = match self.profile.explicit_cli_path() {
            Some(custom) => format!(
                "指定的 `{name}` 路径不存在：{custom}，请检查路径配置 / Configured `{name}` executable not found at `{custom}`"
            ),
            None => format!(
                "未在 PATH 或默认安装目录找到 `{name}`，请安装后重试或手动指定路径 / `{name}` binary not found in PATH or default install locations"
            ),
        };
        ProbeReport {
            ok: false,
            latency_ms: started.elapsed().as_millis() as u64,
            resolved_path_or_url: resolved,
            detected_model: self.profile.explicit_model().map(str::to_string),
            auth_summary: "missing".into(),
            diagnostic: Some(diagnostic),
        }
    }

    fn probe_claude(&self, executable: &Path, cancel: &Cancellation) -> Result<ProbeReport> {
        let started = Instant::now();
        let resolved = executable.display().to_string();

        // Step 1: check `claude auth status` to fail fast on unauthenticated sessions.
        let mut auth_summary = "local-cli".to_string();
        let auth_args = vec!["auth".to_string(), "status".to_string()];
        let meta_timeout = meta_timeout(self.probe_timeout_ms);
        let auth_out = match run_cli_process(executable, &auth_args, None, meta_timeout, cancel) {
            Ok(out) => out,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(err) => {
                return Ok(ProbeReport {
                    ok: false,
                    latency_ms: started.elapsed().as_millis() as u64,
                    resolved_path_or_url: resolved,
                    detected_model: self.profile.explicit_model().map(str::to_string),
                    auth_summary: "error".into(),
                    diagnostic: Some(format_process_error("claude", &err)),
                });
            }
        };
        let auth_combined = combine_output(&auth_out.stdout, &auth_out.stderr);
        if let Some(parsed_auth) = parse_claude_auth_status(&auth_out.stdout, &auth_out.stderr) {
            if !parsed_auth.logged_in {
                return Ok(ProbeReport {
                    ok: false,
                    latency_ms: started.elapsed().as_millis() as u64,
                    resolved_path_or_url: resolved,
                    detected_model: self.profile.explicit_model().map(str::to_string),
                    auth_summary: "unauthenticated".into(),
                    diagnostic: Some(
                        "Claude Code CLI 未登录，请先在终端运行 `claude auth login` 完成认证 / Claude Code CLI is not logged in; run `claude auth login`"
                            .into(),
                    ),
                });
            }
            auth_summary = parsed_auth.summary;
        } else if !auth_out.success() && looks_unauthenticated(&auth_combined) {
            return Ok(ProbeReport {
                ok: false,
                latency_ms: started.elapsed().as_millis() as u64,
                resolved_path_or_url: resolved,
                detected_model: self.profile.explicit_model().map(str::to_string),
                auth_summary: "unauthenticated".into(),
                diagnostic: Some(format!(
                    "Claude Code CLI 鉴权失败，请先在终端登录 / Claude Code CLI authentication failed: {}",
                    short_snippet(&auth_combined)
                )),
            });
        }

        // Step 2: send minimal read-only JSON echo probe.
        let remaining = remaining_timeout(started, self.probe_timeout_ms);
        let args = build_claude_args(self.profile.explicit_model());
        let echo_out =
            match run_cli_process(executable, &args, Some(CLI_PROBE_PROMPT), remaining, cancel) {
                Ok(out) => out,
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(err) => {
                    return Ok(ProbeReport {
                        ok: false,
                        latency_ms: started.elapsed().as_millis() as u64,
                        resolved_path_or_url: resolved,
                        detected_model: self.profile.explicit_model().map(str::to_string),
                        auth_summary,
                        diagnostic: Some(format_process_error("claude", &err)),
                    });
                }
            };

        evaluate_cli_echo_probe(
            "claude",
            resolved,
            started,
            auth_summary,
            self.profile.explicit_model(),
            echo_out,
        )
    }

    fn probe_codex(&self, executable: &Path, cancel: &Cancellation) -> Result<ProbeReport> {
        let started = Instant::now();
        let resolved = executable.display().to_string();

        // Step 1: check `codex --version`.
        let version_args = vec!["--version".to_string()];
        let meta_timeout = meta_timeout(self.probe_timeout_ms);
        let ver_out = match run_cli_process(executable, &version_args, None, meta_timeout, cancel) {
            Ok(out) => out,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(err) => {
                return Ok(ProbeReport {
                    ok: false,
                    latency_ms: started.elapsed().as_millis() as u64,
                    resolved_path_or_url: resolved,
                    detected_model: self.profile.explicit_model().map(str::to_string),
                    auth_summary: "error".into(),
                    diagnostic: Some(format_process_error("codex", &err)),
                });
            }
        };
        let version_str = first_non_empty_line(&ver_out.stdout)
            .or_else(|| first_non_empty_line(&ver_out.stderr))
            .map(str::to_string);
        let auth_summary = match version_str {
            Some(v) => format!("codex-cli ({v})"),
            None => "codex-cli".to_string(),
        };

        // Step 2: minimal `codex exec --ignore-user-config --json` probe with temp-file stdin.
        let remaining = remaining_timeout(started, self.probe_timeout_ms);
        let args = build_codex_args(self.profile.explicit_model());
        let echo_out =
            match run_cli_process(executable, &args, Some(CLI_PROBE_PROMPT), remaining, cancel) {
                Ok(out) => out,
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(err) => {
                    return Ok(ProbeReport {
                        ok: false,
                        latency_ms: started.elapsed().as_millis() as u64,
                        resolved_path_or_url: resolved,
                        detected_model: self.profile.explicit_model().map(str::to_string),
                        auth_summary,
                        diagnostic: Some(format_process_error("codex", &err)),
                    });
                }
            };

        evaluate_cli_echo_probe(
            "codex",
            resolved,
            started,
            auth_summary,
            self.profile.explicit_model(),
            echo_out,
        )
    }

    fn probe_agy(&self, executable: &Path, cancel: &Cancellation) -> Result<ProbeReport> {
        let started = Instant::now();
        let resolved = executable.display().to_string();

        // Step 1: check `agy --version`.
        let version_args = vec!["--version".to_string()];
        let meta_timeout = meta_timeout(self.probe_timeout_ms);
        let ver_out = match run_cli_process(executable, &version_args, None, meta_timeout, cancel) {
            Ok(out) => out,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(err) => {
                return Ok(ProbeReport {
                    ok: false,
                    latency_ms: started.elapsed().as_millis() as u64,
                    resolved_path_or_url: resolved,
                    detected_model: self.profile.explicit_model().map(str::to_string),
                    auth_summary: "error".into(),
                    diagnostic: Some(format_process_error("agy", &err)),
                });
            }
        };
        let version_str = first_non_empty_line(&ver_out.stdout)
            .or_else(|| first_non_empty_line(&ver_out.stderr))
            .map(str::to_string);
        let auth_summary = match version_str {
            Some(v) => format!("agy-cli ({v})"),
            None => "agy-cli".to_string(),
        };

        // Step 2: minimal headless `agy -p <prompt> --output-format json` probe (stdin null).
        let remaining = remaining_timeout(started, self.probe_timeout_ms);
        let args = build_agy_args(CLI_PROBE_PROMPT);
        let echo_out = match run_cli_process(executable, &args, None, remaining, cancel) {
            Ok(out) => out,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(err) => {
                return Ok(ProbeReport {
                    ok: false,
                    latency_ms: started.elapsed().as_millis() as u64,
                    resolved_path_or_url: resolved,
                    detected_model: self.profile.explicit_model().map(str::to_string),
                    auth_summary,
                    diagnostic: Some(format_process_error("agy", &err)),
                });
            }
        };

        evaluate_cli_echo_probe(
            "agy",
            resolved,
            started,
            auth_summary,
            self.profile.explicit_model(),
            echo_out,
        )
    }
}

impl AiProvider for CliProvider {
    fn probe(&self, cancel: &Cancellation) -> Result<ProbeReport> {
        cancel.check()?;
        let started = Instant::now();
        let Some(executable) = self.resolve_binary() else {
            return Ok(self.missing_binary_report(started));
        };
        match self.profile.kind {
            AiProviderKind::ClaudeCodeCli => self.probe_claude(&executable, cancel),
            AiProviderKind::CodexCli => self.probe_codex(&executable, cancel),
            AiProviderKind::AgyCli => self.probe_agy(&executable, cancel),
            AiProviderKind::OpenAiCompatibleApi
            | AiProviderKind::AnthropicApi
            | AiProviderKind::GeminiApi => Err(Error::InvalidInput),
        }
    }

    fn complete_json(
        &self,
        req: &StructuredRequest,
        cancel: &Cancellation,
    ) -> Result<serde_json::Value> {
        cancel.check()?;
        let executable = self.resolve_binary().ok_or(Error::NotFound)?;
        let prompt = format_cli_prompt(req);
        let timeout = Duration::from_millis(req.timeout_ms.max(100));

        let output = match self.profile.kind {
            AiProviderKind::ClaudeCodeCli => {
                let args = build_claude_args(self.profile.explicit_model());
                run_cli_process(&executable, &args, Some(&prompt), timeout, cancel)?
            }
            AiProviderKind::CodexCli => {
                let args = build_codex_args(self.profile.explicit_model());
                run_cli_process(&executable, &args, Some(&prompt), timeout, cancel)?
            }
            AiProviderKind::AgyCli => {
                let args = build_agy_args(&prompt);
                run_cli_process(&executable, &args, None, timeout, cancel)?
            }
            AiProviderKind::OpenAiCompatibleApi
            | AiProviderKind::AnthropicApi
            | AiProviderKind::GeminiApi => return Err(Error::InvalidInput),
        };

        if let Some(err_msg) = detect_envelope_error(&output.stdout) {
            return Err(Error::Io {
                kind: std::io::ErrorKind::Other,
                message: err_msg,
            });
        }
        if !output.success() {
            let combined = combine_output(&output.stdout, &output.stderr);
            return Err(Error::Io {
                kind: std::io::ErrorKind::Other,
                message: format!(
                    "CLI exited with status {:?}: {}",
                    output.exit_code,
                    short_snippet(&combined)
                ),
            });
        }
        extract_json_value(&output.stdout)
    }
}

struct ProcessOutput {
    exit_code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl ProcessOutput {
    fn success(&self) -> bool {
        self.exit_code == Some(0)
    }
}

/// RAII temporary prompt file redirected to child `stdin` to avoid Windows pipe deadlocks.
struct TempPromptFile {
    path: PathBuf,
}

impl TempPromptFile {
    fn create(contents: &str) -> Result<Self> {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..32 {
            let seq = TEMP_PROMPT_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("rove-ai-prompt-{pid}-{seq}.txt"));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    use std::io::Write;
                    file.write_all(contents.as_bytes())?;
                    file.flush()?;
                    return Ok(Self { path });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err.into()),
            }
        }
        Err(Error::Io {
            kind: std::io::ErrorKind::AlreadyExists,
            message: "failed to allocate temporary prompt file".into(),
        })
    }

    fn open_readonly(&self) -> Result<File> {
        Ok(File::open(&self.path)?)
    }
}

impl Drop for TempPromptFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn run_cli_process(
    executable: &Path,
    args: &[String],
    stdin_prompt: Option<&str>,
    timeout: Duration,
    cancel: &Cancellation,
) -> Result<ProcessOutput> {
    cancel.check()?;
    let _temp_prompt = match stdin_prompt {
        Some(prompt) => Some(TempPromptFile::create(prompt)?),
        None => None,
    };

    let mut cmd = build_command(executable, args);
    match &_temp_prompt {
        Some(temp) => {
            let file = temp.open_readonly()?;
            cmd.stdin(Stdio::from(file));
        }
        None => {
            cmd.stdin(Stdio::null());
        }
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    // Start suspended so the shim cannot spawn anything before it joins the job below.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }

    let mut child = cmd.spawn()?;
    // Bind the whole process tree (cmd/powershell shim -> node -> CLI) to a kill-on-close job
    // so timeout / cancellation never leaves orphaned grandchildren holding our pipes open.
    let job = ProcessTreeJob::attach(&child);
    #[cfg(windows)]
    if let Err(err) = resume_suspended_process(child.id()) {
        job.terminate();
        let _ = child.kill();
        let _ = child.wait();
        return Err(err.into());
    }
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = thread::spawn(move || read_capped(stdout_pipe, MAX_OUTPUT_BYTES));
    let stderr_handle = thread::spawn(move || read_capped(stderr_pipe, MAX_OUTPUT_BYTES));

    let started = Instant::now();
    let status = loop {
        if let Err(err) = cancel.check() {
            job.terminate();
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_handle.join();
            let _ = stderr_handle.join();
            return Err(err);
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() >= timeout {
            job.terminate();
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_handle.join();
            let _ = stderr_handle.join();
            return Err(Error::Io {
                kind: std::io::ErrorKind::TimedOut,
                message: format!("CLI command timed out after {} ms", timeout.as_millis()),
            });
        }
        thread::sleep(POLL_INTERVAL);
    };
    // The direct child exited; reap any descendants still holding the output pipes.
    job.terminate();

    let stdout_bytes = stdout_handle.join().unwrap_or_default();
    let stderr_bytes = stderr_handle.join().unwrap_or_default();

    Ok(ProcessOutput {
        exit_code: status.code(),
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
    })
}

/// Resumes the threads of a process created with `CREATE_SUSPENDED` (only its initial thread).
#[cfg(windows)]
fn resume_suspended_process(pid: u32) -> std::io::Result<()> {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
        },
        System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME},
    };
    // SAFETY: plain Win32 calls; every handle opened here is closed before returning and
    // `entry` is a properly sized, initialized THREADENTRY32.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)
            .map_err(|e| std::io::Error::other(format!("thread snapshot: {e}")))?;
        let mut entry = THREADENTRY32 {
            dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut resumed = 0usize;
        let mut more = Thread32First(snapshot, &mut entry).is_ok();
        while more {
            if entry.th32OwnerProcessID == pid {
                if let Ok(thread) = OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) {
                    if ResumeThread(thread) != u32::MAX {
                        resumed += 1;
                    }
                    let _ = CloseHandle(thread);
                }
            }
            more = Thread32Next(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        if resumed == 0 {
            return Err(std::io::Error::other(format!(
                "could not resume suspended CLI process {pid}"
            )));
        }
    }
    Ok(())
}

/// Kill-on-close Windows Job Object owning a spawned CLI and all of its descendants.
struct ProcessTreeJob {
    #[cfg(windows)]
    handle: Option<windows::Win32::Foundation::HANDLE>,
}

impl ProcessTreeJob {
    #[cfg(windows)]
    fn attach(child: &std::process::Child) -> Self {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{
            Foundation::{CloseHandle, HANDLE},
            System::JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
                SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            },
        };
        // SAFETY: plain Win32 calls on handles we own; `info` outlives the call and the
        // child handle stays valid while `child` is borrowed.
        unsafe {
            let Ok(job) = CreateJobObjectW(None, windows::core::PCWSTR::null()) else {
                return Self { handle: None };
            };
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let configured = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .is_ok();
            let process = HANDLE(child.as_raw_handle());
            if configured && AssignProcessToJobObject(job, process).is_ok() {
                Self { handle: Some(job) }
            } else {
                let _ = CloseHandle(job);
                Self { handle: None }
            }
        }
    }

    #[cfg(not(windows))]
    fn attach(_child: &std::process::Child) -> Self {
        Self {}
    }

    /// Terminates every process still in the job (no-op when the job could not be created).
    fn terminate(&self) {
        #[cfg(windows)]
        if let Some(job) = self.handle {
            // SAFETY: `job` is a live job handle owned by `self`.
            unsafe {
                let _ = windows::Win32::System::JobObjects::TerminateJobObject(job, 1);
            }
        }
    }
}

impl Drop for ProcessTreeJob {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(job) = self.handle.take() {
            // SAFETY: closing the handle we created; KILL_ON_JOB_CLOSE reaps leftovers.
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(job);
            }
        }
    }
}

fn read_capped(pipe: Option<impl Read>, limit: usize) -> Vec<u8> {
    let Some(mut pipe) = pipe else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() < limit {
                    let keep = n.min(limit - out.len());
                    out.extend_from_slice(&chunk[..keep]);
                }
            }
            Err(_) => break,
        }
    }
    out
}

fn evaluate_cli_echo_probe(
    cli_name: &str,
    resolved: String,
    started: Instant,
    auth_summary: String,
    configured_model: Option<&str>,
    output: ProcessOutput,
) -> Result<ProbeReport> {
    let latency_ms = started.elapsed().as_millis() as u64;
    let combined = combine_output(&output.stdout, &output.stderr);
    let detected_model = detect_model_from_cli_output(&output.stdout)
        .or_else(|| configured_model.map(str::to_string));

    if let Some(envelope_err) = detect_envelope_error(&output.stdout) {
        let is_auth = looks_unauthenticated(&envelope_err);
        return Ok(ProbeReport {
            ok: false,
            latency_ms,
            resolved_path_or_url: resolved,
            detected_model,
            auth_summary: if is_auth {
                "unauthenticated".into()
            } else {
                auth_summary
            },
            diagnostic: Some(if is_auth {
                format!(
                    "本机 `{cli_name}` 未登录或登录已过期，请先在终端完成认证 / `{cli_name}` is not authenticated: {}",
                    short_snippet(&envelope_err)
                )
            } else {
                format!(
                    "`{cli_name}` 探测返回错误 / `{cli_name}` probe error: {}",
                    short_snippet(&envelope_err)
                )
            }),
        });
    }

    if !output.success() {
        let is_auth = looks_unauthenticated(&combined);
        let diagnostic = if is_auth {
            format!(
                "本机 `{cli_name}` 未登录或鉴权失效，请先在终端完成认证 / `{cli_name}` is not authenticated: {}",
                short_snippet(&combined)
            )
        } else if looks_quota_or_rate_limit(&combined) {
            format!(
                "`{cli_name}` 触发速率限制或额度不足 / `{cli_name}` rate limit or quota exceeded: {}",
                short_snippet(&combined)
            )
        } else {
            format!(
                "`{cli_name}` 执行失败（退出码 {:?}）/ `{cli_name}` exited with {:?}: {}",
                output.exit_code,
                output.exit_code,
                short_snippet(&combined)
            )
        };
        return Ok(ProbeReport {
            ok: false,
            latency_ms,
            resolved_path_or_url: resolved,
            detected_model,
            auth_summary: if is_auth {
                "unauthenticated".into()
            } else {
                auth_summary
            },
            diagnostic: Some(diagnostic),
        });
    }

    match extract_json_value(&output.stdout) {
        Ok(_) => Ok(ProbeReport {
            ok: true,
            latency_ms,
            resolved_path_or_url: resolved,
            detected_model,
            auth_summary,
            diagnostic: None,
        }),
        Err(_) => Ok(ProbeReport {
            ok: false,
            latency_ms,
            resolved_path_or_url: resolved,
            detected_model,
            auth_summary,
            diagnostic: Some(format!(
                "`{cli_name}` 返回内容不是有效 JSON / `{cli_name}` did not return valid JSON: {}",
                short_snippet(&combined)
            )),
        }),
    }
}

struct ClaudeAuthStatus {
    logged_in: bool,
    summary: String,
}

fn parse_claude_auth_status(stdout: &str, stderr: &str) -> Option<ClaudeAuthStatus> {
    let text = if !stdout.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    let val: serde_json::Value = serde_json::from_str(text.trim()).ok()?;
    let logged_in = val.get("loggedIn").and_then(|v| v.as_bool())?;
    let method = val
        .get("authMethod")
        .or_else(|| val.get("subscriptionType"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    let summary = match (logged_in, method) {
        (true, Some(m)) => format!("claude-cli ({m})"),
        (true, None) => "claude-cli (logged-in)".to_string(),
        (false, _) => "unauthenticated".to_string(),
    };
    Some(ClaudeAuthStatus { logged_in, summary })
}

fn detect_envelope_error(stdout: &str) -> Option<String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(msg) = envelope_error_in_value(&val) {
            return Some(msg);
        }
    }
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(line) {
            if let Some(msg) = envelope_error_in_value(&val) {
                return Some(msg);
            }
        }
    }
    None
}

fn envelope_error_in_value(val: &serde_json::Value) -> Option<String> {
    if val.get("is_error").and_then(|v| v.as_bool()) == Some(true) {
        let msg = val
            .get("result")
            .or_else(|| val.get("error"))
            .and_then(|v| v.as_str())
            .unwrap_or("CLI reported is_error=true");
        return Some(msg.to_string());
    }
    let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if kind == "turn.failed" || kind == "error" {
        let msg = val
            .get("error")
            .and_then(|e| {
                e.get("message")
                    .and_then(|m| m.as_str())
                    .or_else(|| e.as_str())
            })
            .or_else(|| val.get("message").and_then(|m| m.as_str()))
            .unwrap_or("CLI reported turn failure");
        return Some(msg.to_string());
    }
    None
}

fn detect_model_from_cli_output(stdout: &str) -> Option<String> {
    let trimmed = stdout.trim();
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(m) = model_from_json_value(&val) {
            return Some(m);
        }
    }
    for line in trimmed.lines().rev() {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(line.trim()) {
            if let Some(m) = model_from_json_value(&val) {
                return Some(m);
            }
        }
    }
    None
}

fn model_from_json_value(val: &serde_json::Value) -> Option<String> {
    if let Some(m) = val.get("model").and_then(|v| v.as_str()) {
        if !m.trim().is_empty() {
            return Some(m.trim().to_string());
        }
    }
    if let Some(usage) = val.get("modelUsage").and_then(|v| v.as_object()) {
        if let Some(first_key) = usage.keys().next() {
            if !first_key.trim().is_empty() {
                return Some(first_key.trim().to_string());
            }
        }
    }
    None
}

fn looks_unauthenticated(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "not logged in",
        "unauthenticated",
        "unauthorized",
        "please log in",
        "please login",
        "auth login",
        "authentication required",
        "authentication failed",
        "invalid api key",
        "missing credentials",
        "no credentials",
        "sign in",
        "token expired",
        "401",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn looks_quota_or_rate_limit(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    ["rate limit", "too many requests", "quota", "429"]
        .iter()
        .any(|needle| lower.contains(needle))
}

fn combine_output(stdout: &str, stderr: &str) -> String {
    match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
        (true, true) => String::new(),
        (false, true) => stdout.trim().to_string(),
        (true, false) => stderr.trim().to_string(),
        (false, false) => format!("{}\n{}", stderr.trim(), stdout.trim()),
    }
}

fn first_non_empty_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|l| !l.is_empty())
}

fn short_snippet(text: &str) -> String {
    let compact: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.len() <= 200 {
        compact
    } else {
        let mut end = 200;
        while !compact.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", &compact[..end])
    }
}

fn meta_timeout(probe_timeout_ms: u64) -> Duration {
    let total = probe_timeout_ms.max(100);
    let cap = DEFAULT_CLI_META_TIMEOUT_MS.max(total / 2);
    Duration::from_millis(total.min(cap))
}

fn remaining_timeout(started: Instant, total_ms: u64) -> Duration {
    let total = Duration::from_millis(total_ms.max(100));
    total
        .checked_sub(started.elapsed())
        .unwrap_or(Duration::from_millis(500))
        .max(Duration::from_millis(500))
}

fn format_process_error(cli_name: &str, err: &Error) -> String {
    match err {
        Error::Io {
            kind: std::io::ErrorKind::TimedOut,
            ..
        } => format!(
            "`{cli_name}` 探测超时，请检查网络或本机 CLI 登录状态 / `{cli_name}` probe timed out"
        ),
        Error::Io { message, .. } => {
            format!("`{cli_name}` 启动或执行失败 / `{cli_name}` execution failed: {message}")
        }
        other => format!("`{cli_name}` 执行失败 / `{cli_name}` error: {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_args_enforce_safe_read_only_flags_and_never_pass_restricted() {
        let args = build_claude_args(None);
        assert_eq!(
            args,
            vec![
                "-p",
                "--permission-mode",
                "plan",
                "--tools",
                "",
                "--output-format",
                "json",
                "--no-session-persistence",
            ]
        );
        assert!(!args.iter().any(|a| a == "--restricted"));
        assert!(!args.iter().any(|a| a == "--model"));

        let with_model = build_claude_args(Some("claude-sonnet-4-5"));
        assert!(!with_model.iter().any(|a| a == "--restricted"));
        assert!(with_model
            .windows(2)
            .any(|w| w == ["--model", "claude-sonnet-4-5"]));
    }

    #[test]
    fn codex_args_only_pass_model_when_explicitly_set() {
        let default_args = build_codex_args(None);
        assert_eq!(default_args, vec!["exec", "--ignore-user-config", "--json"]);
        assert!(!default_args.iter().any(|a| a == "-m"));

        let empty_model = build_codex_args(Some("   "));
        assert!(!empty_model.iter().any(|a| a == "-m"));

        let with_model = build_codex_args(Some("o4-mini"));
        assert_eq!(
            with_model,
            vec!["exec", "--ignore-user-config", "--json", "-m", "o4-mini"]
        );
    }

    #[test]
    fn agy_args_use_headless_print_json_mode() {
        let args = build_agy_args("hello");
        assert_eq!(args, vec!["-p", "hello", "--output-format", "json"]);
    }

    #[test]
    fn discover_cli_finds_well_known_windows_locations_and_path_wrappers() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let appdata = dir.path().join("appdata");
        let path_dir = dir.path().join("bin");
        fs::create_dir_all(home.join(".local").join("bin")).unwrap();
        fs::create_dir_all(appdata.join("npm")).unwrap();
        fs::create_dir_all(&path_dir).unwrap();

        let claude_exe = home.join(".local").join("bin").join("claude.exe");
        let codex_cmd = appdata.join("npm").join("codex.cmd");
        let agy_cmd = path_dir.join("agy.cmd");
        fs::write(&claude_exe, b"stub").unwrap();
        fs::write(&codex_cmd, b"@echo off").unwrap();
        fs::write(&agy_cmd, b"@echo off").unwrap();

        let env = |key: &str| match key {
            "USERPROFILE" => Some(home.as_os_str().to_os_string()),
            "APPDATA" => Some(appdata.as_os_str().to_os_string()),
            "PATH" => Some(path_dir.as_os_str().to_os_string()),
            _ => None,
        };

        assert_eq!(
            discover_cli_with_env(AiProviderKind::ClaudeCodeCli, env),
            Some(claude_exe)
        );
        assert_eq!(
            discover_cli_with_env(AiProviderKind::CodexCli, env),
            Some(codex_cmd)
        );
        assert_eq!(
            discover_cli_with_env(AiProviderKind::AgyCli, env),
            Some(agy_cmd)
        );
        assert_eq!(
            discover_cli_with_env(AiProviderKind::OpenAiCompatibleApi, env),
            None
        );
    }

    #[test]
    fn wrapper_kind_recognizes_cmd_bat_ps1_and_exe() {
        assert_eq!(wrapper_kind(Path::new("claude.exe")), WrapperKind::Direct);
        assert_eq!(wrapper_kind(Path::new("codex.CMD")), WrapperKind::CmdBatch);
        assert_eq!(wrapper_kind(Path::new("tool.bat")), WrapperKind::CmdBatch);
        assert_eq!(
            wrapper_kind(Path::new("codex.ps1")),
            WrapperKind::PowerShell
        );
    }

    #[cfg(windows)]
    #[test]
    fn fake_claude_cmd_probe_and_structured_json_completion_succeed() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-claude.cmd");
        fs::write(
            &script,
            "@echo off\r\n\
             if \"%1\"==\"auth\" (\r\n\
               echo {\"loggedIn\":true,\"authMethod\":\"oauth\"}\r\n\
               exit /b 0\r\n\
             )\r\n\
             echo {\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"{\\\"ok\\\":true,\\\"score\\\":91}\",\"modelUsage\":{\"claude-sonnet-4-5\":{}}}\r\n",
        )
        .unwrap();

        let mut profile = AiProfile::default_claude_cli();
        profile.cli_path = Some(script.display().to_string());
        let provider = CliProvider::new(profile)
            .unwrap()
            .with_probe_timeout_ms(30_000);
        let cancel = Cancellation::default();

        let report = provider.probe(&cancel).unwrap();
        assert!(report.ok, "unexpected failure: {report:?}");
        assert_eq!(report.detected_model.as_deref(), Some("claude-sonnet-4-5"));
        assert!(report.auth_summary.contains("oauth"));
        assert!(report.diagnostic.is_none());

        let req = StructuredRequest {
            system_prompt: "Return JSON".into(),
            user_prompt: "score this".into(),
            max_tokens: 128,
            timeout_ms: 30_000,
        };
        let value = provider.complete_json(&req, &cancel).unwrap();
        assert_eq!(value["ok"], serde_json::json!(true));
        assert_eq!(value["score"], serde_json::json!(91));
    }

    #[cfg(windows)]
    #[test]
    fn fake_codex_ps1_reads_stdin_temp_file_and_returns_jsonl() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-codex.ps1");
        fs::write(
            &script,
            "if ($args -contains '--version') { Write-Output 'codex-cli 0.50.0'; exit 0 }\r\n\
             $stdinText = [Console]::In.ReadToEnd()\r\n\
             if ([string]::IsNullOrWhiteSpace($stdinText)) { Write-Error 'empty stdin'; exit 2 }\r\n\
             Write-Output '{\"type\":\"thread.started\",\"thread_id\":\"t1\"}'\r\n\
             Write-Output '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"```json\\n{\\\"ok\\\":true,\\\"via\\\":\\\"stdin\\\"}\\n```\"}}'\r\n",
        )
        .unwrap();

        let mut profile = AiProfile::default_codex_cli();
        profile.cli_path = Some(script.display().to_string());
        let provider = CliProvider::new(profile)
            .unwrap()
            .with_probe_timeout_ms(30_000);
        let cancel = Cancellation::default();

        let report = provider.probe(&cancel).unwrap();
        assert!(report.ok, "unexpected failure: {report:?}");
        assert!(report.auth_summary.contains("0.50.0"));

        let req = StructuredRequest {
            system_prompt: "sys".into(),
            user_prompt: "analyze diff".into(),
            max_tokens: 64,
            timeout_ms: 30_000,
        };
        let value = provider.complete_json(&req, &cancel).unwrap();
        assert_eq!(value["ok"], serde_json::json!(true));
        assert_eq!(value["via"], serde_json::json!("stdin"));
    }

    #[cfg(windows)]
    #[test]
    fn fake_agy_cmd_distinguishes_missing_binary_and_unauthenticated_exit() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does-not-exist-agy.exe");
        let mut missing_profile = AiProfile::default_agy_cli();
        missing_profile.cli_path = Some(missing.display().to_string());
        let missing_provider = CliProvider::new(missing_profile).unwrap();
        let report = missing_provider.probe(&Cancellation::default()).unwrap();
        assert!(!report.ok);
        assert_eq!(report.auth_summary, "missing");
        assert!(report.diagnostic.as_deref().unwrap_or("").contains("agy"));

        let unauth_script = dir.path().join("fake-agy-unauth.cmd");
        fs::write(
            &unauth_script,
            "@echo off\r\n\
             if \"%1\"==\"--version\" (\r\n\
               echo agy 1.2.0\r\n\
               exit /b 0\r\n\
             )\r\n\
             echo Error: User is not logged in. Please sign in first. 1>&2\r\n\
             exit /b 1\r\n",
        )
        .unwrap();
        let mut unauth_profile = AiProfile::default_agy_cli();
        unauth_profile.cli_path = Some(unauth_script.display().to_string());
        let unauth_provider = CliProvider::new(unauth_profile).unwrap();
        let unauth_report = unauth_provider.probe(&Cancellation::default()).unwrap();
        assert!(!unauth_report.ok);
        assert_eq!(unauth_report.auth_summary, "unauthenticated");
        assert!(unauth_report
            .diagnostic
            .as_deref()
            .unwrap_or("")
            .contains("未登录"));
    }

    /// Repository-derived prompt text (quotes, `&`, `%VAR%`) passed to a `.cmd` shim must reach
    /// the script as data and never be interpreted by cmd.exe.
    #[cfg(windows)]
    #[test]
    fn cmd_wrapper_arguments_cannot_inject_shell_commands() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("agy.cmd");
        fs::write(&script, "@echo off\r\necho ARGS:%*\r\n").unwrap();
        let marker = dir.path().join("pwned.txt");
        let payload = format!(
            "{{\"name\":\"x\"&echo PWNED>{m}&\"\",\"path\":\"%PATH%\"}} & echo PWNED>{m}",
            m = marker.display()
        );
        let output = build_command(&script, &["-p".to_string(), payload])
            .stdin(Stdio::null())
            .output()
            .expect("prompt text with quotes, `&` and `%` must still launch the shim");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("ARGS:"), "script did not run: {stdout}");
        assert!(
            stdout.contains("%PATH%"),
            "`%VAR%` must reach the script literally, not expanded: {stdout}"
        );
        assert!(!marker.exists(), "cmd.exe executed injected command");
    }

    #[cfg(windows)]
    #[test]
    fn grandchild_spawned_at_shim_startup_is_reaped_with_the_job() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("orphan.txt");
        let script = dir.path().join("agy.cmd");
        // The very first thing the shim does is detach a grandchild that writes a marker ~2s
        // later. Because the shim starts suspended and joins the job before running, the
        // grandchild is always inside the job and dies when the shim exits. System32 tools are
        // called by absolute path: with PATH over cmd's 8191-char variable limit (cargo test of
        // several packages prepends every build-script out dir) `start cmd` cannot search PATH
        // and launches through a route that leaves the job, which would test cmd, not us.
        fs::write(
            &script,
            format!(
                "@echo off\r\nstart \"\" /b %SystemRoot%\\System32\\cmd.exe /d /c \"%SystemRoot%\\System32\\PING.EXE -n 3 127.0.0.1 >nul & echo ORPHAN>\"{m}\"\"\r\necho READY\r\n",
                m = marker.display()
            ),
        )
        .unwrap();
        let output = run_cli_process(
            &script,
            &[],
            None,
            Duration::from_secs(10),
            &Cancellation::default(),
        )
        .expect("suspended shim must be resumed and run");
        assert!(output.stdout.contains("READY"), "{}", output.stdout);
        thread::sleep(Duration::from_secs(4));
        assert!(
            !marker.exists(),
            "grandchild outlived the job: process tree was not contained"
        );
    }

    #[cfg(windows)]
    #[test]
    fn fake_agy_cmd_in_spaced_directory_probes_and_completes_json() {
        let dir = tempfile::tempdir().unwrap();
        let spaced = dir.path().join("My Antigravity CLI");
        fs::create_dir_all(&spaced).unwrap();
        let script = spaced.join("agy.cmd");
        fs::write(
            &script,
            "@echo off\r\n\
             if \"%1\"==\"--version\" (\r\n\
               echo agy 1.4.0\r\n\
               exit /b 0\r\n\
             )\r\n\
             echo {\"response\":\"{\\\"ok\\\":true,\\\"source\\\":\\\"agy\\\"}\",\"stats\":{\"ms\":12}}\r\n",
        )
        .unwrap();

        let mut profile = AiProfile::default_agy_cli();
        profile.cli_path = Some(script.display().to_string());
        let provider = CliProvider::new(profile)
            .unwrap()
            .with_probe_timeout_ms(30_000);
        let cancel = Cancellation::default();

        let report = provider.probe(&cancel).unwrap();
        assert!(report.ok, "unexpected failure: {report:?}");
        assert!(report.auth_summary.contains("1.4.0"));

        let req = StructuredRequest {
            system_prompt: "Return JSON".into(),
            user_prompt: "Select top cards".into(),
            max_tokens: 64,
            timeout_ms: 30_000,
        };
        let value = provider.complete_json(&req, &cancel).unwrap();
        assert_eq!(value["ok"], serde_json::json!(true));
        assert_eq!(value["source"], serde_json::json!("agy"));
    }

    #[cfg(windows)]
    #[test]
    fn fake_claude_unauthenticated_auth_status_fails_fast_and_cancellation_stops_probe() {
        let dir = tempfile::tempdir().unwrap();
        let unauth_script = dir.path().join("claude-unauth.cmd");
        fs::write(
            &unauth_script,
            "@echo off\r\n\
             if \"%1\"==\"auth\" (\r\n\
               echo {\"loggedIn\":false}\r\n\
               exit /b 0\r\n\
             )\r\n\
             exit /b 99\r\n",
        )
        .unwrap();

        let mut profile = AiProfile::default_claude_cli();
        profile.cli_path = Some(unauth_script.display().to_string());
        let provider = CliProvider::new(profile).unwrap();
        let report = provider.probe(&Cancellation::default()).unwrap();
        assert!(!report.ok);
        assert_eq!(report.auth_summary, "unauthenticated");
        assert!(report
            .diagnostic
            .as_deref()
            .unwrap_or("")
            .contains("claude auth login"));

        // Cancellation interrupts a slow script promptly.
        let slow_script = dir.path().join("slow-agy.ps1");
        fs::write(&slow_script, "Start-Sleep -Seconds 15\r\n").unwrap();
        let mut slow_profile = AiProfile::default_agy_cli();
        slow_profile.cli_path = Some(slow_script.display().to_string());
        let slow_provider = CliProvider::new(slow_profile)
            .unwrap()
            .with_probe_timeout_ms(10_000);
        let cancel = Cancellation::default();
        let cancel_trigger = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(120));
            cancel_trigger.cancel();
        });
        let started = Instant::now();
        let err = slow_provider.probe(&cancel).unwrap_err();
        assert_eq!(err, Error::Cancelled);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn meta_timeout_respects_short_and_extended_probe_budgets() {
        assert_eq!(meta_timeout(2_000), Duration::from_millis(2_000));
        assert_eq!(
            meta_timeout(DEFAULT_CLI_PROBE_TIMEOUT_MS),
            Duration::from_millis(DEFAULT_CLI_META_TIMEOUT_MS)
        );
        assert_eq!(meta_timeout(30_000), Duration::from_millis(15_000));
    }
}
