//! GitHub Copilot CLI (`copilot`) agent driver: `--model`, `--add-dir`, `-i`, and `--resume`/`--continue`.

use crate::agents::{AgentDriver, LaunchSpec, driver_cfg, resolve_binary};
use crate::workspace::{Ctx, sh_quote};
use anyhow::Result;

pub struct CopilotDriver;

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
    if let Some(cfg) = driver_cfg(ctx, "copilot") {
        for arg in &cfg.extra_args {
            parts.push(sh_quote(arg));
        }
    }
    parts
}

impl AgentDriver for CopilotDriver {
    fn id(&self) -> &str {
        "copilot"
    }

    fn default_binary(&self) -> &str {
        "copilot"
    }

    fn supports_native_hooks(&self) -> bool {
        false
    }

    fn build_launch_cmd(&self, ctx: &Ctx, spec: &LaunchSpec) -> Result<String> {
        let bin = resolve_binary(ctx, self);
        let flags = common_flags(ctx, spec).join(" ");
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
        let flags = common_flags(ctx, spec).join(" ");
        match session_id {
            Some(id) => Ok(format!("{bin} {flags} --resume {}", sh_quote(id))),
            None => Ok(format!("{bin} {flags} --continue")),
        }
    }
}
