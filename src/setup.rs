//! `poulpe setup` — interactive AI-guided configuration wizard.
//!
//! Scans the current workspace (git repos, siblings, branches, remotes, existing agent folders,
//! installed CLIs), builds a grounded setup prompt with the embedded Poulpe config reference,
//! and launches the detected coding agent interactively in the user's terminal to interview the
//! user, write `poulpe.yaml` / `poulpe.json`, and validate it via `poulpe config validate` and
//! `poulpe doctor`.

use crate::agents::{detect_agents, resolve_agent_id, which_bin};
use crate::authoring::{self, ForegroundLaunchOpts, MapOpts};
use crate::config::find_config;
use crate::config::schema::Config;
use crate::init::InitFormat;
use crate::workspace::{Ctx, sh_quote};
use anyhow::{Context, Result, bail};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

const CONFIG_DOC: &str = include_str!("../docs/configuration.md");

#[derive(Clone, Debug, Default)]
pub struct SetupOpts {
    pub agent: Option<String>,
    pub model: Option<String>,
    pub format: Option<InitFormat>,
    pub output: Option<PathBuf>,
    pub dry_run: bool,
    /// Automatically run `poulpe map` after setup validates `poulpe.yaml`.
    pub run_map: bool,
    /// Skip prompting to run `poulpe map` after setup completes.
    pub no_map: bool,
}

#[derive(Clone, Debug)]
pub struct WorkspaceProbe {
    pub cwd: PathBuf,
    pub project_guess: String,
    pub existing_config: Option<PathBuf>,
    pub is_git_repo: bool,
    pub git_branch: Option<String>,
    pub git_remote_url: Option<String>,
    pub forge_hint: String,
    pub sibling_git_repos: Vec<String>,
    pub existing_dirs: Vec<String>,
    pub detected_agents: Vec<String>,
    pub env_hints: Vec<String>,
}

fn run_out(dir: &Path, prog: &str, args: &[&str]) -> Option<String> {
    Command::new(prog)
        .args(args)
        .current_dir(dir)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Inspect `cwd` and its parent directory so the setup agent asks smart, grounded questions.
pub fn inspect_workspace(cwd: &Path, ctx: &Ctx) -> WorkspaceProbe {
    let project_guess = cwd
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "my-project".into());

    let existing_config = find_config(cwd)
        .filter(|(root, _)| root == cwd)
        .map(|(_, p)| p);

    let is_git_repo = run_out(cwd, "git", &["rev-parse", "--is-inside-work-tree"])
        .is_some_and(|s| s == "true");
    let git_branch = if is_git_repo {
        run_out(cwd, "git", &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
            .map(|s| s.trim_start_matches("origin/").to_string())
            .or_else(|| run_out(cwd, "git", &["rev-parse", "--abbrev-ref", "HEAD"]))
    } else {
        None
    };
    let git_remote_url = if is_git_repo {
        run_out(cwd, "git", &["remote", "get-url", "origin"])
    } else {
        None
    };
    let forge_hint = match git_remote_url.as_deref() {
        Some(u) if u.contains("github.com") => "github".into(),
        Some(u) if u.contains("gitlab") => "gitlab".into(),
        Some(_) => "other/custom".into(),
        None => "none".into(),
    };

    let mut sibling_git_repos = Vec::new();
    if let Some(parent) = cwd.parent() {
        let mut entries: Vec<String> = std::fs::read_dir(parent)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                if p == cwd || !p.is_dir() {
                    return None;
                }
                if p.join(".git").exists() {
                    Some(e.file_name().to_string_lossy().into_owned())
                } else {
                    None
                }
            })
            .collect();
        entries.sort();
        entries.truncate(30);
        sibling_git_repos = entries;
    }

    let interesting = [
        ".agents",
        ".claude",
        ".codex",
        ".github",
        "AGENTS.md",
        "briefs",
        "service-map",
        "wiki",
        "stories",
        "triage",
        ".env",
    ];
    let existing_dirs = interesting
        .iter()
        .filter(|rel| cwd.join(rel).exists())
        .map(|s| (*s).to_string())
        .collect();

    let detected_agents = detect_agents(ctx)
        .into_iter()
        .filter(|d| d.found_path.is_some())
        .map(|d| format!("{} ({})", d.id, d.binary))
        .collect();

    let mut env_hints = Vec::new();
    if which_bin("gh").is_some() {
        env_hints.push("gh CLI installed".into());
    }
    if which_bin("glab").is_some() {
        env_hints.push("glab CLI installed".into());
    }
    for var in ["JIRA_BASE_URL", "JIRA_BEARER_TOKEN", "LINEAR_API_KEY"] {
        if std::env::var_os(var).is_some() {
            env_hints.push(format!("{var} is set"));
        }
    }

    WorkspaceProbe {
        cwd: cwd.to_path_buf(),
        project_guess,
        existing_config,
        is_git_repo,
        git_branch,
        git_remote_url,
        forge_hint,
        sibling_git_repos,
        existing_dirs,
        detected_agents,
        env_hints,
    }
}

/// Resolve output path and format (`--output` extension overrides `--format`, default `poulpe.yaml`).
pub fn resolve_output_and_format(cwd: &Path, opts: &SetupOpts) -> (PathBuf, &'static str) {
    if let Some(out) = &opts.output {
        let abs = if out.is_absolute() {
            out.clone()
        } else {
            cwd.join(out)
        };
        let fmt = match opts.format {
            Some(InitFormat::Json) => "json",
            Some(InitFormat::Yaml) => "yaml",
            None => {
                if abs
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"))
                {
                    "json"
                } else {
                    "yaml"
                }
            }
        };
        return (abs, fmt);
    }
    match opts.format {
        Some(InitFormat::Json) => (cwd.join("poulpe.json"), "json"),
        _ => (cwd.join("poulpe.yaml"), "yaml"),
    }
}

/// Build the interactive setup prompt given to the coding agent.
pub fn build_setup_prompt(
    probe: &WorkspaceProbe,
    output_path: &Path,
    format: &str,
    poulpe_bin: &str,
) -> String {
    let siblings = if probe.sibling_git_repos.is_empty() {
        "(none detected)".to_string()
    } else {
        probe.sibling_git_repos.join(", ")
    };
    let existing_paths = if probe.existing_dirs.is_empty() {
        "(none)".to_string()
    } else {
        probe.existing_dirs.join(", ")
    };
    let agents = if probe.detected_agents.is_empty() {
        "(none detected on PATH)".to_string()
    } else {
        probe.detected_agents.join(", ")
    };
    let env_hints = if probe.env_hints.is_empty() {
        "(none)".to_string()
    } else {
        probe.env_hints.join(", ")
    };
    let existing_cfg = probe
        .existing_config
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "(none)".into());

    format!(
        r#"You are the interactive Poulpe setup assistant. Your goal is to interview the user, design a clean and accurate Poulpe configuration file for their workflow, write it to `{output}`, and verify it using `{poulpe} config validate` and `{poulpe} doctor`.

## Detected Workspace Snapshot
- Working directory: `{cwd}`
- Suggested project name: `{project}`
- Existing Poulpe config: `{existing_cfg}`
- Target output file: `{output}` (format: `{format}`)
- Git repository: `{is_git}` (branch: `{branch}`, remote: `{remote}`, forge hint: `{forge}`)
- Sibling git repositories in `..`: {siblings}
- Existing workspace directories/files: {existing_paths}
- Installed coding agents: {agents}
- Tool / env hints: {env_hints}

## Interview Protocol
1. **Keep it conversational and concise.** Ask 2–4 focused questions per turn, using the detected workspace facts above to suggest sensible defaults (don't ask for facts you already know unless confirming).
2. Cover these areas before writing the file:
   - **Topology & repos**: single-repo (`worktrees`) vs multi-repo (`sibling_repos` or `explicit_map`), any hosted shared libraries, git `base_branch` and branch templates.
   - **Agents & models**: default agent (`auto`, `claude`, `antigravity`, `codex`, `copilot`, or custom), `master_model` (orchestrator), `worker_model` (default implementation workers), and any per-repo model/agent overrides (`agents.models_by_repo` or `workspace.repos.<repo>.model`).
   - **Workflow lanes & post-stages**: which lanes they want (`dag`, `staged` with a pre-DAG gate file like `investigation.md`, `pool` for batch triage/sweeps) and ordered `post_stages` (`merge_wait`, `worker_session` with optional `skip_if`, `command`, `retro`).
   - **Pre-orchestration authoring (`map`, `refine`, `dispatch`)**: ask whether they want the optional `refine` stage enabled (`refine.enabled: true` for larger teams writing stories/specs, or `false` to jump straight to `poulpe dispatch`), where their component map (`workspace.service_map_dir`, default `service-map`) and product docs (`workspace.product_docs`) live, whether they want strict contract approval (`dispatch.require_approved_contract`), and whether they use custom skills or extensions (`skill`, `extra_instructions`, `extra_instructions_file`). Note: after setup finishes, `poulpe map` can investigate the configured codebases to prefill `service-map/` — don't try to map every codebase inside this setup session.
   - **Optional integrations**: Git forge (`github`, `gitlab`, `command`, or `none`, plus `pr_sync`), Issue tracker (`jira`, `github_issues`, `linear`, `command`, or `none`, plus optional forward-only `auto_transition`), Docs sync (`git_log`, `command`, or `none`), and Retro & cost analytics.
   - **Portable skills & shims**: ask whether they also want to install `.agents/skills/poulpe-*`, `AGENTS.md`, and `.claude/` / `.github/` shims (you can run `{poulpe} skills sync` or create them directly without overwriting their new config).
3. If an existing config already exists at `{output}`, read it first and ask whether to update it or start fresh.
4. **Before writing `{output}`**, show a short summary of the planned configuration and confirm with the user.
5. **Write `{output}`** cleanly in `{format}` format (omitting unused defaults to keep it readable, with helpful comments if YAML).
6. **Mandatory verification**: run:
   - `{poulpe} --config {output_q} config validate`
   - `{poulpe} --config {output_q} doctor`
   If validation reports any error, fix `{output}` and re-run until both succeed cleanly. You may also run `{poulpe} config schema` to double-check exact field names.
7. Summarize what was created and how to start using Poulpe (`poulpe`, `poulpe start <ANCHOR>`, etc.).

---

## Poulpe Configuration Reference

{doc}
"#,
        output = output_path.display(),
        output_q = sh_quote(&output_path.to_string_lossy()),
        poulpe = poulpe_bin,
        cwd = probe.cwd.display(),
        project = probe.project_guess,
        existing_cfg = existing_cfg,
        format = format,
        is_git = probe.is_git_repo,
        branch = probe.git_branch.as_deref().unwrap_or("unknown"),
        remote = probe.git_remote_url.as_deref().unwrap_or("none"),
        forge = probe.forge_hint,
        siblings = siblings,
        existing_paths = existing_paths,
        agents = agents,
        env_hints = env_hints,
        doc = CONFIG_DOC,
    )
}

/// Build the foreground interactive command `(program, args)` for the chosen coding agent.
pub fn build_foreground_command(
    ctx: &Ctx,
    agent_id: &str,
    model: Option<&str>,
    prompt: &str,
) -> Result<(String, Vec<String>)> {
    authoring::build_foreground_command(
        ctx,
        agent_id,
        &ForegroundLaunchOpts {
            session_tag: "setup".into(),
            model: model.map(String::from),
            ..Default::default()
        },
        prompt,
    )
}

/// Run `poulpe setup` interactively in the current terminal (or print plan on `--dry-run`).
pub fn run_setup(cwd: &Path, opts: &SetupOpts) -> Result<Vec<String>> {
    // Load existing config if present for driver/model defaults, otherwise use Config::default()
    let ctx = match find_config(cwd) {
        Some((root, p)) => match crate::config::load_file(&p) {
            Ok(cfg) => Ctx::new(root, Some(p), cfg),
            Err(_) => Ctx::new(cwd.to_path_buf(), None, Config::default()),
        },
        None => Ctx::new(cwd.to_path_buf(), None, Config::default()),
    };

    let probe = inspect_workspace(cwd, &ctx);
    let (output_path, format) = resolve_output_and_format(cwd, opts);
    let agent_id = resolve_agent_id(&ctx, opts.agent.as_deref())?;
    let model = opts
        .model
        .clone()
        .or_else(|| ctx.cfg.agents.master_model.clone());

    let poulpe_bin = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "poulpe".into());
    let prompt = build_setup_prompt(&probe, &output_path, format, &poulpe_bin);
    let (bin, args) = build_foreground_command(&ctx, &agent_id, model.as_deref(), &prompt)?;

    if opts.dry_run {
        let mut out = vec![
            format!("Setup agent : {agent_id} (binary: {bin})"),
            format!(
                "Model       : {}",
                model.as_deref().unwrap_or("(agent default)")
            ),
            format!("Output      : {} ({format})", output_path.display()),
            format!("Command     : {bin} <{} arg(s)>", args.len()),
            String::new(),
            "--- Prompt preview (first 35 lines) ---".into(),
        ];
        out.extend(prompt.lines().take(35).map(String::from));
        return Ok(out);
    }

    if ctx.agent_bin_override.is_none() && which_bin(&bin).is_none() {
        bail!(
            "coding agent `{agent_id}` (binary `{bin}`) not found on PATH.\n\
             Install one of: claude, agy (antigravity), codex, or copilot — \
             or pass `--agent <name>`, or run `poulpe init` for non-AI setup."
        );
    }

    eprintln!(
        "Launching Poulpe AI setup with `{agent_id}`{} -> {} ...",
        model
            .as_deref()
            .map(|m| format!(" (model: {m})"))
            .unwrap_or_default(),
        output_path.display()
    );

    let status = Command::new(&bin)
        .args(&args)
        .current_dir(cwd)
        .status()
        .with_context(|| format!("failed to launch `{bin}`"))?;

    if !status.success() {
        bail!("setup agent `{bin}` exited with status {status}");
    }

    let mut out = Vec::new();
    if output_path.is_file() {
        match crate::config::load_file(&output_path) {
            Ok(loaded_cfg) => {
                out.push(format!(
                    "Setup complete: {} is valid! Run `poulpe doctor` or `poulpe` to launch the dashboard.",
                    output_path.display()
                ));
                let root = output_path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| cwd.to_path_buf());
                let new_ctx = Ctx::new(root, Some(output_path.clone()), loaded_cfg);
                let map_index = new_ctx.service_map_dir().join("index.md");
                let should_map = if opts.no_map {
                    false
                } else if opts.run_map {
                    true
                } else if !map_index.is_file() && std::io::stdin().is_terminal() {
                    eprint!(
                        "Prefill `{}/` by investigating your configured codebases now (`poulpe map`)? [Y/n] ",
                        new_ctx.cfg.workspace.service_map_dir
                    );
                    let _ = std::io::stderr().flush();
                    let mut answer = String::new();
                    std::io::stdin()
                        .read_line(&mut answer)
                        .ok()
                        .is_some()
                        && matches!(
                            answer.trim().to_ascii_lowercase().as_str(),
                            "" | "y" | "yes"
                        )
                } else {
                    false
                };

                if should_map {
                    let map_lines = authoring::run_map(
                        &new_ctx,
                        &MapOpts {
                            repos: Vec::new(),
                            agent: opts.agent.clone(),
                            model: opts.model.clone(),
                            dry_run: false,
                        },
                    )?;
                    out.extend(map_lines);
                } else if !map_index.is_file() {
                    out.push(format!(
                        "Next: run `poulpe map` to investigate your codebases and prefill `{}/`.",
                        new_ctx.cfg.workspace.service_map_dir
                    ));
                }
            }
            Err(e) => out.push(format!(
                "Warning: {} was written but failed validation ({e}). Run `poulpe --config {} config validate` to inspect.",
                output_path.display(),
                output_path.display()
            )),
        }
    } else {
        out.push(format!(
            "Setup session ended (no file written at {}).",
            output_path.display()
        ));
    }
    Ok(out)
}
