//! Config-driven custom agent driver defined under `agents.drivers.<id>`.

use crate::agents::{AgentDriver, LaunchSpec, resolve_binary};
use crate::config::schema::AgentDriverConfig;
use crate::config::template;
use crate::workspace::{Ctx, sh_quote};
use anyhow::Result;

pub struct CustomDriver {
    pub id: String,
    pub cfg: AgentDriverConfig,
}

impl CustomDriver {
    fn format_flags(&self, spec: &LaunchSpec) -> (String, String, String) {
        let model_flag = match &spec.model {
            Some(m) if !m.is_empty() => {
                let tpl = self
                    .cfg
                    .model_flag
                    .as_deref()
                    .unwrap_or("--model {model}");
                template::fill(tpl, &[("model", &sh_quote(m))])
            }
            _ => String::new(),
        };
        let add_dir_tpl = self
            .cfg
            .add_dir_flag
            .as_deref()
            .unwrap_or("--add-dir {dir}");
        let add_dirs = spec
            .add_dirs
            .iter()
            .map(|d| template::fill(add_dir_tpl, &[("dir", &sh_quote(&d.to_string_lossy()))]))
            .collect::<Vec<_>>()
            .join(" ");
        let extra = self
            .cfg
            .extra_args
            .iter()
            .map(|a| sh_quote(a))
            .collect::<Vec<_>>()
            .join(" ");
        (model_flag, add_dirs, extra)
    }
}

impl AgentDriver for CustomDriver {
    fn id(&self) -> &str {
        &self.id
    }

    fn default_binary(&self) -> &str {
        self.cfg.binary.as_deref().unwrap_or(&self.id)
    }

    fn supports_native_hooks(&self) -> bool {
        false
    }

    fn build_launch_cmd(&self, ctx: &Ctx, spec: &LaunchSpec) -> Result<String> {
        let bin = resolve_binary(ctx, self);
        let (model_flag, add_dirs, extra) = self.format_flags(spec);
        let seed_q = sh_quote(&spec.seed_file.to_string_lossy());
        let prompt_q = sh_quote(&spec.seed_prompt);
        let tpl = self
            .cfg
            .launch_template
            .as_deref()
            .unwrap_or("{bin} {model_flag} {add_dirs} {extra} \"$(cat {seed_file})\"");
        Ok(template::fill(
            tpl,
            &[
                ("bin", &bin),
                ("model_flag", &model_flag),
                ("add_dirs", &add_dirs),
                ("extra", &extra),
                ("seed_file", &seed_q),
                ("prompt", &prompt_q),
            ],
        ))
    }

    fn build_resume_cmd(
        &self,
        ctx: &Ctx,
        spec: &LaunchSpec,
        session_id: Option<&str>,
    ) -> Result<String> {
        let bin = resolve_binary(ctx, self);
        let (model_flag, add_dirs, extra) = self.format_flags(spec);
        let sid = session_id.map(sh_quote).unwrap_or_default();
        let tpl = self
            .cfg
            .resume_template
            .as_deref()
            .unwrap_or("{bin} {model_flag} {add_dirs} {extra} --continue");
        Ok(template::fill(
            tpl,
            &[
                ("bin", &bin),
                ("model_flag", &model_flag),
                ("add_dirs", &add_dirs),
                ("extra", &extra),
                ("session_id", &sid),
            ],
        ))
    }
}
