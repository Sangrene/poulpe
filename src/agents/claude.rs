//! Claude Code (`claude`) agent driver: hooks, `--settings`, `--mcp-config`, `--model`,
//! `--resume`, folder trust detection (`~/.claude.json`), and transcript lookup.

use crate::agents::{AgentDriver, LaunchSpec, driver_cfg, resolve_binary};
use crate::workspace::state::write_json;
use crate::workspace::{Ctx, sh_quote};
use anyhow::Result;
use serde_json::json;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

pub struct ClaudeDriver;

pub const HOOK_EVENTS: [&str; 4] = ["UserPromptSubmit", "PreToolUse", "Notification", "Stop"];

fn hooks_json(ctx: &Ctx, anchor: &str, who: &str) -> serde_json::Value {
    let mut hooks = serde_json::Map::new();
    for ev in HOOK_EVENTS {
        let command = format!(
            "{} hook {} {} {} --driver claude",
            ctx.self_cmd(),
            sh_quote(anchor),
            sh_quote(who),
            ev
        );
        hooks.insert(
            ev.into(),
            json!([{"hooks": [{"type": "command", "command": command}]}]),
        );
    }
    serde_json::Value::Object(hooks)
}

fn write_settings(ctx: &Ctx, spec: &LaunchSpec) -> Result<(PathBuf, Option<PathBuf>)> {
    let settings_path = ctx
        .state_dir(&spec.anchor)
        .join(format!("{}.settings.json", spec.who));
    let mut s = json!({
        "hooks": hooks_json(ctx, &spec.anchor, &spec.who),
    });
    if let Some(line_cmd) = &spec.status_line_cmd {
        s["statusLine"] = json!({"type": "command", "command": line_cmd});
    }
    if !spec.allow_permissions.is_empty() || !spec.deny_permissions.is_empty() {
        let mut perms = serde_json::Map::new();
        if !spec.allow_permissions.is_empty() {
            perms.insert("allow".into(), json!(spec.allow_permissions));
        }
        if !spec.deny_permissions.is_empty() {
            perms.insert("deny".into(), json!(spec.deny_permissions));
        }
        s["permissions"] = serde_json::Value::Object(perms);
    }
    write_json(&settings_path, &s)?;

    let mcp_path = if !spec.mcp_servers.is_empty() {
        let p = ctx
            .state_dir(&spec.anchor)
            .join(format!("{}.mcp.json", spec.who));
        let mut servers = serde_json::Map::new();
        for (name, srv) in &spec.mcp_servers {
            let mut obj = json!({
                "command": srv.command,
                "args": srv.args,
            });
            if !srv.env.is_empty() {
                obj["env"] = json!(srv.env);
            }
            servers.insert(name.clone(), obj);
        }
        write_json(&p, &json!({"mcpServers": servers}))?;
        Some(p)
    } else {
        None
    };

    Ok((settings_path, mcp_path))
}

fn common_flags(
    ctx: &Ctx,
    spec: &LaunchSpec,
    settings_path: &Path,
    mcp_path: Option<&Path>,
) -> Vec<String> {
    let mut parts = Vec::new();
    if let Some(m) = &spec.model
        && !m.is_empty()
    {
        parts.push(format!("--model {}", sh_quote(m)));
    }
    if let Some(cfg) = driver_cfg(ctx, "claude") {
        for arg in &cfg.extra_args {
            parts.push(sh_quote(arg));
        }
    }
    if let Some(mcp) = mcp_path {
        parts.push(format!("--mcp-config {}", sh_quote(&mcp.to_string_lossy())));
    }
    parts.push(format!(
        "--settings {}",
        sh_quote(&settings_path.to_string_lossy())
    ));
    for dir in &spec.add_dirs {
        parts.push(format!("--add-dir {}", sh_quote(&dir.to_string_lossy())));
    }
    parts
}

impl AgentDriver for ClaudeDriver {
    fn id(&self) -> &str {
        "claude"
    }

    fn default_binary(&self) -> &str {
        "claude"
    }

    fn supports_native_hooks(&self) -> bool {
        true
    }

    fn preflight_trust_warning(&self, ctx: &Ctx, cwd: &Path) -> Option<String> {
        let enabled = driver_cfg(ctx, "claude")
            .and_then(|c| c.trust_check)
            .unwrap_or(true);
        if !enabled || ctx.agent_bin_override.is_some() {
            return None;
        }
        if asks_trust(cwd) {
            Some(format!(
                "first session in {}: choose \"Yes, I trust this folder\" in its window (Enter alone exits)",
                cwd.file_name().unwrap_or_default().to_string_lossy()
            ))
        } else {
            None
        }
    }

    fn build_launch_cmd(&self, ctx: &Ctx, spec: &LaunchSpec) -> Result<String> {
        let bin = resolve_binary(ctx, self);
        let (settings, mcp) = write_settings(ctx, spec)?;
        let flags = common_flags(ctx, spec, &settings, mcp.as_deref()).join(" ");
        if spec.is_master && spec.add_dirs.is_empty() {
            Ok(format!("{} {} {}", bin, flags, sh_quote(&spec.seed_prompt)))
        } else {
            Ok(format!(
                "{} {} -- \"$(cat {})\"",
                bin,
                flags,
                sh_quote(&spec.seed_file.to_string_lossy())
            ))
        }
    }

    fn build_resume_cmd(
        &self,
        ctx: &Ctx,
        spec: &LaunchSpec,
        session_id: Option<&str>,
    ) -> Result<String> {
        let bin = resolve_binary(ctx, self);
        let (settings, mcp) = write_settings(ctx, spec)?;
        let flags = common_flags(ctx, spec, &settings, mcp.as_deref()).join(" ");
        let how = match session_id {
            Some(id) => format!("--resume {}", sh_quote(id)),
            None if spec.is_master => sh_quote(&spec.seed_prompt),
            None => "--continue".into(),
        };
        Ok(format!("{bin} {flags} {how}"))
    }

    fn find_transcript_session(&self, cwd: &Path, seed_prefix: &str) -> Option<String> {
        find_transcript(cwd, seed_prefix)
    }
}

// --------------------------------------------------------------------------- trust & transcripts

pub fn asks_trust(dir: &Path) -> bool {
    let config = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .map(|d| d.join(".claude.json"));
    let Some(text) = config.and_then(|c| std::fs::read_to_string(c).ok()) else {
        return true;
    };
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(v) => !trust_accepted(&v, dir),
        Err(_) => true,
    }
}

pub fn trust_accepted(config: &serde_json::Value, dir: &Path) -> bool {
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    config
        .get("projects")
        .and_then(|p| p.get(dir.to_string_lossy().as_ref()))
        .and_then(|p| p.get("hasTrustDialogAccepted"))
        .and_then(|t| t.as_bool())
        .unwrap_or(false)
}

pub fn projects_dir() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude")))
        .map(|d| d.join("projects"))
}

pub fn project_name(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

pub fn first_user_text(path: &Path) -> Option<String> {
    let f = std::fs::File::open(path).ok()?;
    for line in BufReader::new(f).lines().take(60) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line.ok()?) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) != Some("user") {
            continue;
        }
        let c = v.get("message")?.get("content")?;
        return Some(match c.as_str() {
            Some(s) => s.to_string(),
            None => c
                .as_array()?
                .iter()
                .filter_map(|x| x.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join(" "),
        });
    }
    None
}

pub fn find_transcript(cwd: &Path, prefix: &str) -> Option<String> {
    let dir = projects_dir()?.join(project_name(cwd));
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .filter(|p| first_user_text(p).is_some_and(|t| t.starts_with(prefix)))
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
}
