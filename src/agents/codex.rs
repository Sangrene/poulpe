//! OpenAI Codex CLI (`codex`) agent driver: `--model`, `--add-dir`, `notify` hook, and `codex resume`.

use crate::agents::{AgentDriver, LaunchSpec, driver_cfg, resolve_binary};
use crate::workspace::{Ctx, sh_quote};
use anyhow::Result;

pub struct CodexDriver;

fn common_flags(ctx: &Ctx, spec: &LaunchSpec) -> Vec<String> {
    let mut parts = Vec::new();
    if let Some(m) = &spec.model
        && !m.is_empty()
    {
        parts.push(format!("--model {}", sh_quote(m)));
    }
    for dir in &spec.add_dirs {
        parts.push(format!("--add-dir {}", sh_quote(&dir.to_string_lossy())));
    }
    // Wire Codex's `notify` callback into `poulpe hook` so turn completion updates live state.
    let notify_cmd = format!(
        "{} hook {} {} agent-turn-complete --driver codex",
        ctx.self_cmd(),
        sh_quote(&spec.anchor),
        sh_quote(&spec.who)
    );
    parts.push(format!(
        "-c {}",
        sh_quote(&format!(
            "notify=[\"sh\",\"-c\",{}]",
            serde_json::to_string(&notify_cmd).unwrap_or_else(|_| "\"true\"".into())
        ))
    ));
    if let Some(cfg) = driver_cfg(ctx, "codex") {
        for arg in &cfg.extra_args {
            parts.push(sh_quote(arg));
        }
    }
    parts
}

impl AgentDriver for CodexDriver {
    fn id(&self) -> &str {
        "codex"
    }

    fn default_binary(&self) -> &str {
        "codex"
    }

    fn supports_native_hooks(&self) -> bool {
        // Codex has turn-complete notify + pane activity heuristic.
        false
    }

    fn build_launch_cmd(&self, ctx: &Ctx, spec: &LaunchSpec) -> Result<String> {
        let bin = resolve_binary(ctx, self);
        let flags = common_flags(ctx, spec).join(" ");
        Ok(format!(
            "{} {} \"$(cat {})\"",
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
        let flags = common_flags(ctx, spec).join(" ");
        match session_id {
            Some(id) => Ok(format!("{bin} resume {} {flags}", sh_quote(id))),
            None => Ok(format!("{bin} resume --last {flags}")),
        }
    }
}
