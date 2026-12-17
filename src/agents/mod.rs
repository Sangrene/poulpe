//! Multi-agent runtime abstraction, auto-detection, command building, and hook normalization.
//!
//! Built-in drivers: `claude`, `antigravity` (`agy`), `codex`, `copilot`, plus user-defined `custom` drivers.

pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod copilot;
pub mod custom;

use crate::config::schema::{AgentDriverConfig, McpServerConfig};
use crate::workspace::{Ctx, now_iso, state::Live};
use anyhow::{Result, bail};
use indexmap::IndexMap;
use regex::Regex;
use std::path::{Path, PathBuf};

/// Everything needed to launch or resume an agent session in tmux.
#[derive(Clone, Debug)]
pub struct LaunchSpec {
    pub anchor: String,
    pub who: String,
    pub is_master: bool,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub add_dirs: Vec<PathBuf>,
    pub allow_permissions: Vec<String>,
    pub deny_permissions: Vec<String>,
    pub mcp_servers: IndexMap<String, McpServerConfig>,
    pub seed_file: PathBuf,
    pub seed_prompt: String,
    pub status_line_cmd: Option<String>,
}

/// Result of inspecting an agent's capabilities & availability on this machine.
#[derive(Clone, Debug)]
pub struct DetectedAgent {
    pub id: String,
    pub binary: String,
    pub found_path: Option<PathBuf>,
    pub native_hooks: bool,
    pub native_resume: bool,
}

pub trait AgentDriver: Send + Sync {
    fn id(&self) -> &str;
    fn default_binary(&self) -> &str;
    fn supports_native_hooks(&self) -> bool;
    fn supports_native_resume(&self) -> bool {
        true
    }
    /// Whether this agent might prompt for interactive folder trust before hooks fire.
    fn preflight_trust_warning(&self, _ctx: &Ctx, _cwd: &Path) -> Option<String> {
        None
    }
    /// Build shell command to start a fresh interactive session.
    fn build_launch_cmd(&self, ctx: &Ctx, spec: &LaunchSpec) -> Result<String>;
    /// Build shell command to resume a closed session.
    fn build_resume_cmd(
        &self,
        ctx: &Ctx,
        spec: &LaunchSpec,
        session_id: Option<&str>,
    ) -> Result<String>;
    /// Best-effort fallback to discover a prior conversation ID from local transcripts.
    fn find_transcript_session(&self, _cwd: &Path, _seed_prefix: &str) -> Option<String> {
        None
    }
    /// Parse hook stdin JSON into normalized `Live` state.
    fn parse_hook(&self, event: &str, stdin: &str) -> Live {
        default_parse_hook(event, stdin)
    }
    /// Optional pane-text regexes that indicate the agent is waiting for human input.
    fn input_prompt_patterns(&self, ctx: &Ctx) -> Vec<String> {
        ctx.cfg
            .agents
            .drivers
            .get(self.id())
            .map(|d| d.input_prompt_patterns.clone())
            .unwrap_or_default()
    }
}

pub fn default_parse_hook(event: &str, stdin: &str) -> Live {
    let data: serde_json::Value = serde_json::from_str(stdin).unwrap_or_default();
    let get_s = |keys: &[&str]| -> String {
        for k in keys {
            if let Some(s) = data.get(*k).and_then(|v| v.as_str())
                && !s.is_empty()
            {
                return s.to_string();
            }
        }
        String::new()
    };
    let (state, detail) = match event {
        "Notification" => {
            let ntype = get_s(&["notification_type", "notificationType"]);
            let state = if ntype == "idle_prompt" {
                "idle"
            } else {
                "needs_input"
            };
            let msg = get_s(&["message", "detail"])
                .chars()
                .take(120)
                .collect::<String>();
            (state, msg)
        }
        "Stop" | "PostInvocation" | "agent-turn-complete" => ("idle", String::new()),
        _ => ("working", String::new()),
    };
    let session = {
        let id = get_s(&["session_id", "conversationId", "conversation_id", "thread-id"]);
        if id.is_empty() { None } else { Some(id) }
    };
    Live {
        state: state.into(),
        detail,
        event: event.into(),
        at: now_iso(),
        session,
    }
}

/// Instantiate a driver by normalized ID (`claude`, `antigravity`/`agy`, `codex`, `copilot`, or configured custom driver).
pub fn driver_for(ctx: &Ctx, name: &str) -> Result<Box<dyn AgentDriver>> {
    let id = normalize_agent_id(name);
    match id.as_str() {
        "claude" => Ok(Box::new(claude::ClaudeDriver)),
        "antigravity" => Ok(Box::new(antigravity::AntigravityDriver)),
        "codex" => Ok(Box::new(codex::CodexDriver)),
        "copilot" => Ok(Box::new(copilot::CopilotDriver)),
        other => {
            if let Some(cfg) = ctx.cfg.agents.drivers.get(other) {
                Ok(Box::new(custom::CustomDriver {
                    id: other.to_string(),
                    cfg: cfg.clone(),
                }))
            } else {
                bail!(
                    "unknown agent `{name}` (supported: claude, antigravity, codex, copilot, or define under agents.drivers.{name})"
                )
            }
        }
    }
}

pub fn normalize_agent_id(name: &str) -> String {
    match name.trim().to_ascii_lowercase().as_str() {
        "agy" | "antigravity" | "gemini" => "antigravity".into(),
        "claude" | "claude-code" => "claude".into(),
        "codex" | "openai-codex" => "codex".into(),
        "copilot" | "gh-copilot" => "copilot".into(),
        other => other.to_string(),
    }
}

/// Resolve the effective binary path/name for a driver.
pub fn resolve_binary(ctx: &Ctx, driver: &dyn AgentDriver) -> String {
    if let Some(ov) = &ctx.agent_bin_override {
        return ov.clone();
    }
    if let Some(cfg) = ctx.cfg.agents.drivers.get(driver.id())
        && let Some(b) = &cfg.binary
        && !b.is_empty()
    {
        return b.clone();
    }
    driver.default_binary().to_string()
}

pub fn driver_cfg<'a>(ctx: &'a Ctx, id: &str) -> Option<&'a AgentDriverConfig> {
    ctx.cfg.agents.drivers.get(id)
}

/// Search PATH for an executable binary.
pub fn which_bin(bin: &str) -> Option<PathBuf> {
    let p = Path::new(bin);
    if p.is_absolute() || bin.contains('/') {
        return p.is_file().then(|| p.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(bin);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Probe all known & custom agents on this machine (used by auto-detection and `poulpe doctor`).
pub fn detect_agents(ctx: &Ctx) -> Vec<DetectedAgent> {
    let mut ids: Vec<String> = ctx
        .cfg
        .agents
        .detect_order
        .iter()
        .map(|s| normalize_agent_id(s))
        .collect();
    for builtin in ["claude", "antigravity", "codex", "copilot"] {
        if !ids.iter().any(|x| x == builtin) {
            ids.push(builtin.into());
        }
    }
    for custom_id in ctx.cfg.agents.drivers.keys() {
        let norm = normalize_agent_id(custom_id);
        if !ids.iter().any(|x| x == &norm) {
            ids.push(norm);
        }
    }
    let mut out = Vec::new();
    for id in ids {
        if let Ok(drv) = driver_for(ctx, &id) {
            let bin = resolve_binary(ctx, drv.as_ref());
            let found = which_bin(&bin);
            out.push(DetectedAgent {
                id: drv.id().to_string(),
                binary: bin,
                found_path: found,
                native_hooks: drv.supports_native_hooks(),
                native_resume: drv.supports_native_resume(),
            });
        }
    }
    out
}

/// Resolve an agent spec (`auto` or explicit ID) to a concrete driver ID.
pub fn resolve_agent_id(ctx: &Ctx, spec: Option<&str>) -> Result<String> {
    let raw = spec
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| std::env::var("POULPE_AGENT").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| ctx.cfg.agents.default.clone());

    if !raw.eq_ignore_ascii_case("auto") {
        let drv = driver_for(ctx, &raw)?;
        return Ok(drv.id().to_string());
    }

    // 1. If a test stub override is active, return the first preferred driver directly.
    if ctx.agent_bin_override.is_some() {
        let first = ctx
            .cfg
            .agents
            .detect_order
            .first()
            .map(String::as_str)
            .unwrap_or("claude");
        return Ok(normalize_agent_id(first));
    }

    let detected = detect_agents(ctx);
    let is_avail = |id: &str| {
        detected
            .iter()
            .any(|d| d.id == id && d.found_path.is_some())
    };

    // 2. Active parent agent runtime environment hints
    let env_hints: &[(&str, &str)] = &[
        ("CLAUDECODE", "claude"),
        ("ANTIGRAVITY_CLI", "antigravity"),
        ("CODEX_SANDBOX", "codex"),
        ("CODEX_THREAD_ID", "codex"),
        ("COPILOT_CLI", "copilot"),
    ];
    for &(var, id) in env_hints {
        if std::env::var_os(var).is_some() && is_avail(id) {
            return Ok(id.into());
        }
    }

    // 3. Workspace convention hints (paired with binary availability)
    let ws_hints: &[(&str, &str)] = &[
        (".claude/CLAUDE.md", "claude"),
        (".claude/settings.json", "claude"),
        (".agents/hooks.json", "antigravity"),
        (".codex/config.toml", "codex"),
        (".github/copilot-instructions.md", "copilot"),
    ];
    for &(rel, id) in ws_hints {
        if ctx.root.join(rel).exists() && is_avail(id) {
            return Ok(id.into());
        }
    }

    // 4. First installed binary in `agents.detect_order`
    for pref in &ctx.cfg.agents.detect_order {
        let id = normalize_agent_id(pref);
        if is_avail(&id) {
            return Ok(id);
        }
    }

    // 5. Fallback to first installed of any known agent, else first in detect_order
    if let Some(any) = detected.iter().find(|d| d.found_path.is_some()) {
        return Ok(any.id.clone());
    }
    let fallback = ctx
        .cfg
        .agents
        .detect_order
        .first()
        .map(|s| normalize_agent_id(s))
        .unwrap_or_else(|| "claude".into());
    Ok(fallback)
}

/// Heuristic pane inspection for agents without native `Notification` hooks (e.g. Codex, Copilot).
/// Returns `Some("needs_input")` if pane tail matches an interactive approval/question prompt.
pub fn heuristic_pane_state(pane_text: &str, extra_patterns: &[String]) -> Option<(&'static str, String)> {
    let default_patterns = [
        r"(?i)(allow|approve|trust this folder|do you want to proceed|press enter to confirm|\[y/n\]|\(y/n\))",
        r"(?i)(requires? approval|waiting for (your )?input)",
    ];
    let tail: String = pane_text
        .lines()
        .rev()
        .take(12)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n");

    for pat in extra_patterns
        .iter()
        .map(String::as_str)
        .chain(default_patterns.iter().copied())
    {
        if let Ok(re) = Regex::new(pat)
            && let Some(m) = re.find(&tail)
        {
            return Some(("needs_input", m.as_str().chars().take(100).collect()));
        }
    }
    None
}
