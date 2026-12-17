//! Antigravity (`agy`) agent driver: `--settings`, `--model`, `--add-dir`, `-i`, `--resume`,
//! lifecycle hooks (`SessionStart`, `PreInvocation`, `PreToolUse`, `Stop`), and `conversationId` capture.

use crate::agents::{AgentDriver, LaunchSpec, driver_cfg, resolve_binary};
use crate::workspace::state::write_json;
use crate::workspace::{Ctx, sh_quote};
use anyhow::Result;
use serde_json::json;
use std::path::PathBuf;

pub struct AntigravityDriver;

fn write_settings(ctx: &Ctx, spec: &LaunchSpec) -> Result<PathBuf> {
    let settings_path = ctx
        .state_dir(&spec.anchor)
        .join(format!("{}.agy.settings.json", spec.who));

    let hook_cmd = |ev: &str| -> String {
        format!(
            "{} hook {} {} {} --driver antigravity",
            ctx.self_cmd(),
            sh_quote(&spec.anchor),
            sh_quote(&spec.who),
            ev
        )
    };

    let mut s = json!({
        "hooks": {
            "poulpe": {
                "SessionStart": [
                    {"type": "command", "command": hook_cmd("SessionStart")}
                ],
                "PreInvocation": [
                    {"type": "command", "command": hook_cmd("PreInvocation")}
                ],
                "PreToolUse": [
                    {"matcher": "*", "hooks": [{"type": "command", "command": hook_cmd("PreToolUse")}]}
                ],
                "Stop": [
                    {"type": "command", "command": hook_cmd("Stop")}
                ]
            }
        }
    });

    if !spec.mcp_servers.is_empty() {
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
        s["mcpServers"] = serde_json::Value::Object(servers);
    }

    write_json(&settings_path, &s)?;
    Ok(settings_path)
}

fn common_flags(ctx: &Ctx, spec: &LaunchSpec, settings_path: &std::path::Path) -> Vec<String> {
    let mut parts = Vec::new();
    if let Some(m) = &spec.model
        && !m.is_empty()
    {
        parts.push(format!("--model {}", sh_quote(m)));
    }
    if let Some(cfg) = driver_cfg(ctx, "antigravity") {
        for arg in &cfg.extra_args {
            parts.push(sh_quote(arg));
        }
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

impl AgentDriver for AntigravityDriver {
    fn id(&self) -> &str {
        "antigravity"
    }

    fn default_binary(&self) -> &str {
        "agy"
    }

    fn supports_native_hooks(&self) -> bool {
        true
    }

    fn build_launch_cmd(&self, ctx: &Ctx, spec: &LaunchSpec) -> Result<String> {
        let bin = resolve_binary(ctx, self);
        let settings = write_settings(ctx, spec)?;
        let flags = common_flags(ctx, spec, &settings).join(" ");
        Ok(format!(
            "{} {} -i \"$(cat {})\"",
            bin,
            flags,
            sh_quote(&spec.seed_file.to_string_lossy())
        ))
    }

    fn build_resume_cmd(
        &self,
        ctx: &Ctx,
        spec: &LaunchSpec,
        session_id: Option<&str>,
    ) -> Result<String> {
        let bin = resolve_binary(ctx, self);
        let settings = write_settings(ctx, spec)?;
        let flags = common_flags(ctx, spec, &settings).join(" ");
        let how = match session_id {
            Some(id) => format!("--resume {}", sh_quote(id)),
            None if spec.is_master => format!("-i {}", sh_quote(&spec.seed_prompt)),
            None => "--continue".into(),
        };
        Ok(format!("{bin} {flags} {how}"))
    }
}
