//! Pre-orchestration authoring workflows: `poulpe map`, `poulpe refine`, and `poulpe dispatch`.
//!
//! Each command launches a foreground interactive coding-agent session seeded with grounded
//! workspace context, supports full skill/prompt overrides *or* lightweight extensions
//! (`extra_instructions`, `extra_instructions_file`, `context_files`), and hands off cleanly to
//! deterministic Rust validation (`poulpe check`) and orchestration (`poulpe start`).

use crate::agents::{driver_for, resolve_agent_id, resolve_binary, which_bin};
use crate::config::schema::Topology;
use crate::config::{resolve_mcp, resolve_permissions, template};
use crate::engine::check;
use crate::workspace::brief::front_matter;
use crate::workspace::state::write_json;
use crate::workspace::{Ctx, now_local};
use anyhow::{Context, Result, bail};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, Default)]
pub struct MapOpts {
    /// Specific component/repo names to map or refresh (empty = all discovered components).
    pub repos: Vec<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub dry_run: bool,
}

#[derive(Clone, Debug, Default)]
pub struct RefineOpts {
    /// Optional initial feature idea, topic, or ticket reference.
    pub topic: Option<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    /// Run even if `refine.enabled: false` in config.
    pub force: bool,
    pub dry_run: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DispatchOpts {
    /// Optional anchor ID (e.g. `FEAT-42`); if omitted, agreed during the session.
    pub anchor: Option<String>,
    /// Optional target DAG lane (defaults to `dispatch.default_lane` or config's default lane).
    pub lane: Option<String>,
    /// Optional input (feature idea, story path, or tracker key(s)).
    pub input: Option<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub dry_run: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ForegroundLaunchOpts {
    pub session_tag: String,
    pub model: Option<String>,
    pub add_dirs: Vec<PathBuf>,
    pub permissions_profile: Option<String>,
    pub mcp_profile: Option<String>,
    pub anchor_hint: Option<String>,
}

/// Build an interactive foreground `(program, args)` invocation with optional `--add-dir`,
/// permissions settings, and MCP config profiles.
pub fn build_foreground_command(
    ctx: &Ctx,
    agent_id: &str,
    opts: &ForegroundLaunchOpts,
    prompt: &str,
) -> Result<(String, Vec<String>)> {
    let drv = driver_for(ctx, agent_id)?;
    let bin = resolve_binary(ctx, drv.as_ref());
    let mut args = Vec::new();

    if let Some(m) = opts.model.as_deref().filter(|s| !s.is_empty()) {
        if let Some(cfg) = ctx.cfg.agents.drivers.get(drv.id())
            && let Some(tpl) = &cfg.model_flag
        {
            for tok in tpl.replace("{model}", m).split_whitespace() {
                args.push(tok.to_string());
            }
        } else {
            args.push("--model".into());
            args.push(m.to_string());
        }
    }

    if let Some(cfg) = ctx.cfg.agents.drivers.get(drv.id()) {
        args.extend(cfg.extra_args.clone());
    }

    // Optional settings/MCP files for drivers that accept them natively (claude, antigravity)
    let root_s = ctx.root.to_string_lossy().to_string();
    let anchor_s = opts.anchor_hint.as_deref().unwrap_or("");
    let artifacts_s = if anchor_s.is_empty() {
        ctx.artifacts_root().to_string_lossy().to_string()
    } else {
        ctx.artifacts_dir(anchor_s).to_string_lossy().to_string()
    };
    let vars = [
        ("anchor", anchor_s),
        ("run", ""),
        ("root", root_s.as_str()),
        ("artifacts_dir", artifacts_s.as_str()),
        ("poulpe", "poulpe"),
    ];

    let (allow, deny) = match opts.permissions_profile.as_deref().filter(|s| !s.is_empty()) {
        Some(name) => resolve_permissions(&ctx.cfg, name, &vars)?,
        None => (Vec::new(), Vec::new()),
    };
    let mcp_servers = match opts.mcp_profile.as_deref().filter(|s| !s.is_empty()) {
        Some(name) => resolve_mcp(&ctx.cfg, name, &vars)?,
        None => indexmap::IndexMap::new(),
    };

    if (!allow.is_empty() || !deny.is_empty() || !mcp_servers.is_empty())
        && matches!(drv.id(), "claude" | "antigravity")
    {
        let auth_dir = ctx.state_root().join("_authoring");
        let tag = if opts.session_tag.is_empty() {
            "session"
        } else {
            opts.session_tag.as_str()
        };
        if drv.id() == "claude" {
            if !allow.is_empty() || !deny.is_empty() {
                let mut perms = serde_json::Map::new();
                if !allow.is_empty() {
                    perms.insert("allow".into(), json!(allow));
                }
                if !deny.is_empty() {
                    perms.insert("deny".into(), json!(deny));
                }
                let settings_path = auth_dir.join(format!("{tag}.settings.json"));
                write_json(&settings_path, &json!({ "permissions": perms }))?;
                args.push("--settings".into());
                args.push(settings_path.to_string_lossy().into_owned());
            }
            if !mcp_servers.is_empty() {
                let mut servers = serde_json::Map::new();
                for (name, srv) in &mcp_servers {
                    let mut obj = json!({ "command": srv.command, "args": srv.args });
                    if !srv.env.is_empty() {
                        obj["env"] = json!(srv.env);
                    }
                    servers.insert(name.clone(), obj);
                }
                let mcp_path = auth_dir.join(format!("{tag}.mcp.json"));
                write_json(&mcp_path, &json!({ "mcpServers": servers }))?;
                args.push("--mcp-config".into());
                args.push(mcp_path.to_string_lossy().into_owned());
            }
        } else if drv.id() == "antigravity" && !mcp_servers.is_empty() {
            let mut servers = serde_json::Map::new();
            for (name, srv) in &mcp_servers {
                let mut obj = json!({ "command": srv.command, "args": srv.args });
                if !srv.env.is_empty() {
                    obj["env"] = json!(srv.env);
                }
                servers.insert(name.clone(), obj);
            }
            let settings_path = auth_dir.join(format!("{tag}.agy.settings.json"));
            write_json(&settings_path, &json!({ "mcpServers": servers }))?;
            args.push("--settings".into());
            args.push(settings_path.to_string_lossy().into_owned());
        }
    }

    // Extra readable directories (`--add-dir` or custom `add_dir_flag`)
    let mut added_any_dir = false;
    for dir in &opts.add_dirs {
        let dir_s = dir.to_string_lossy();
        if let Some(cfg) = ctx.cfg.agents.drivers.get(drv.id())
            && let Some(tpl) = &cfg.add_dir_flag
        {
            for tok in tpl.replace("{dir}", &dir_s).split_whitespace() {
                args.push(tok.to_string());
            }
        } else {
            args.push("--add-dir".into());
            args.push(dir_s.into_owned());
        }
        added_any_dir = true;
    }

    match drv.id() {
        "antigravity" | "copilot" => {
            args.push("-i".into());
            args.push(prompt.to_string());
        }
        "claude" => {
            if added_any_dir {
                args.push("--".into());
            }
            args.push(prompt.to_string());
        }
        _ => {
            args.push(prompt.to_string());
        }
    }

    Ok((bin, args))
}

fn poulpe_bin_string() -> String {
    std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "poulpe".into())
}

fn git_short_head(dir: &Path) -> Option<String> {
    Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(dir)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

fn git_commits_since(dir: &Path, sha: &str) -> Option<u32> {
    Command::new("git")
        .args(["rev-list", "--count", &format!("{sha}..HEAD")])
        .current_dir(dir)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .parse::<u32>()
                .ok()
        })
}

fn list_md_files(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.ends_with(".md") { Some(n) } else { None }
        })
        .collect();
    out.sort();
    out
}

/// Apply optional override (`prompt` / `prompt_file`) or fallback default, then append
/// `context_files` and `extra_instructions` / `extra_instructions_file`.
#[allow(clippy::too_many_arguments)]
fn compose_authoring_prompt(
    ctx: &Ctx,
    prompt_override: Option<&str>,
    prompt_file: Option<&str>,
    default_prompt: String,
    extra_instructions: Option<&str>,
    extra_instructions_file: Option<&str>,
    context_files: &[String],
    vars: &[(&str, &str)],
) -> Result<String> {
    let mut base = if let Some(p) = prompt_override.filter(|s| !s.trim().is_empty()) {
        template::fill(p, vars)
    } else if let Some(f) = prompt_file.filter(|s| !s.trim().is_empty()) {
        let p = ctx.resolve_rel(f);
        let raw = std::fs::read_to_string(&p)
            .with_context(|| format!("read prompt_file {}", p.display()))?;
        template::fill(&raw, vars)
    } else {
        default_prompt
    };

    if !context_files.is_empty() {
        base.push_str("\n\n## Additional Project Context Files\nRead these workspace paths as relevant:\n");
        for f in context_files {
            base.push_str(&format!("- `{f}`\n"));
        }
    }

    if let Some(extra) = extra_instructions.filter(|s| !s.trim().is_empty()) {
        base.push_str("\n\n## Project-Specific Instructions\n");
        base.push_str(&template::fill(extra, vars));
        base.push('\n');
    }
    if let Some(f) = extra_instructions_file.filter(|s| !s.trim().is_empty()) {
        let p = ctx.resolve_rel(f);
        let raw = std::fs::read_to_string(&p)
            .with_context(|| format!("read extra_instructions_file {}", p.display()))?;
        base.push_str("\n\n## Project-Specific Instructions\n");
        base.push_str(&template::fill(&raw, vars));
        base.push('\n');
    }

    Ok(base)
}

fn spawn_foreground(
    ctx: &Ctx,
    bin: &str,
    args: &[String],
    agent_id: &str,
    label: &str,
) -> Result<()> {
    if ctx.agent_bin_override.is_none() && which_bin(bin).is_none() {
        bail!(
            "coding agent `{agent_id}` (binary `{bin}`) not found on PATH.\n\
             Install one of: claude, agy (antigravity), codex, or copilot — or pass `--agent <name>`."
        );
    }
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .current_dir(&ctx.root)
        .env("POULPE_ROOT", &ctx.root);
    if let Some(cfg_path) = &ctx.config_path {
        cmd.env("POULPE_CONFIG", cfg_path);
    }
    if let Some(sock) = &ctx.tmux_socket {
        cmd.env("POULPE_TMUX_SOCKET", sock);
    }
    let status = cmd
        .status()
        .with_context(|| format!("failed to launch `{bin}` for {label}"))?;
    if !status.success() {
        bail!("{label} agent `{bin}` exited with status {status}");
    }
    Ok(())
}

fn dry_run_lines(
    label: &str,
    agent_id: &str,
    bin: &str,
    model: Option<&str>,
    skill: &str,
    add_dirs: &[PathBuf],
    prompt: &str,
) -> Vec<String> {
    let mut out = vec![
        format!("Command     : poulpe {label}"),
        format!("Agent       : {agent_id} (binary: {bin})"),
        format!("Model       : {}", model.unwrap_or("(agent default)")),
        format!("Skill       : {skill}"),
    ];
    if !add_dirs.is_empty() {
        let joined: Vec<String> = add_dirs
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        out.push(format!("Add dirs    : {}", joined.join(", ")));
    }
    out.push(String::new());
    out.push("--- Prompt preview ---".into());
    out.extend(prompt.lines().map(String::from));
    out
}

// --------------------------------------------------------------------------- poulpe map

/// Resolve `(name, path)` targets for `poulpe map`.
pub fn resolve_map_targets(ctx: &Ctx, requested: &[String]) -> Result<Vec<(String, PathBuf)>> {
    if requested.is_empty() {
        return Ok(ctx.discover_repos());
    }
    let mut targets = Vec::new();
    for name in requested {
        if ctx.cfg.workspace.topology == Topology::Worktrees {
            let p = ctx.find_repo(name).unwrap_or_else(|_| ctx.root.clone());
            targets.push((name.clone(), p));
        } else {
            let p = ctx.find_repo(name)?;
            targets.push((name.clone(), p));
        }
    }
    Ok(targets)
}

pub fn run_map(ctx: &Ctx, opts: &MapOpts) -> Result<Vec<String>> {
    let targets = resolve_map_targets(ctx, &opts.repos)?;
    let agent_spec = opts
        .agent
        .as_deref()
        .or(ctx.cfg.map.agent.as_deref());
    let agent_id = resolve_agent_id(ctx, agent_spec)?;
    let model = opts
        .model
        .clone()
        .or_else(|| ctx.cfg.map.model.clone())
        .or_else(|| ctx.cfg.agents.master_model.clone());
    let skill = ctx
        .cfg
        .map
        .skill
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("poulpe-map");

    let map_dir = ctx.service_map_dir();
    let map_dir_rel = &ctx.cfg.workspace.service_map_dir;
    let today = now_local("%Y-%m-%d");
    let poulpe = poulpe_bin_string();

    let root_canon = ctx.root.canonicalize().unwrap_or_else(|_| ctx.root.clone());
    let mut add_dirs: Vec<PathBuf> = Vec::new();
    let mut repo_lines = Vec::new();
    let mut repo_names = Vec::new();
    for (name, path) in &targets {
        repo_names.push(name.clone());
        let sha = git_short_head(path).unwrap_or_else(|| "unknown".into());
        let desc = ctx
            .cfg
            .lookup_repo_cfg(name)
            .and_then(|r| r.description.as_deref())
            .map(|d| format!(" — {d}"))
            .unwrap_or_default();
        let doc_path = ctx.component_doc_path(name);
        let exists = if doc_path.is_file() {
            "exists (refresh)"
        } else {
            "missing (create)"
        };
        repo_lines.push(format!(
            "- `{name}`: `{}` (HEAD `{sha}`, map page: `{}` [{exists}]){desc}",
            path.display(),
            doc_path.display()
        ));
        let p_canon = path.canonicalize().unwrap_or_else(|_| path.clone());
        if p_canon != root_canon && !add_dirs.contains(path) {
            add_dirs.push(path.clone());
        }
    }
    if !ctx.cfg.workspace.hosted_libraries.names.is_empty() {
        repo_lines.push(format!(
            "- Hosted shared libraries (no standalone checkout): {}",
            ctx.cfg.workspace.hosted_libraries.names.join(", ")
        ));
    }

    let repos_csv = repo_names.join(", ");
    let root_s = ctx.root.to_string_lossy().to_string();
    let topology_s = format!("{:?}", ctx.cfg.workspace.topology);
    let vars = [
        ("service_map_dir", map_dir_rel.as_str()),
        ("repos", repos_csv.as_str()),
        ("root", root_s.as_str()),
        ("date", today.as_str()),
        ("poulpe", poulpe.as_str()),
        ("skill", skill),
    ];

    let scope_note = if opts.repos.is_empty() {
        if ctx.cfg.workspace.topology == Topology::Worktrees {
            "Map the logical components/modules of this repository into `<service_map_dir>/index.md` and one `<component>.md` per major module.".to_string()
        } else {
            "Map all discovered repositories into `<service_map_dir>/index.md` and one `<repo>.md` per repository.".to_string()
        }
    } else {
        format!(
            "Refresh/create component map pages specifically for: {} (and update `{map_dir_rel}/index.md`).",
            opts.repos.join(", ")
        )
    };

    let existing_pages = list_md_files(&map_dir);
    let existing_s = if existing_pages.is_empty() {
        "(none yet)".into()
    } else {
        existing_pages.join(", ")
    };

    let default_prompt = format!(
        r#"Invoke the `{skill}` skill and follow it.

## Map Run Context
- Project: `{project}` (topology: `{topology}`)
- Workspace root: `{root}`
- Service map directory: `{map_dir_rel}` (`{map_dir_abs}`)
- Existing map files: {existing_s}
- Today's date: `{today}`
- Scope: {scope_note}

## Target Components / Repositories
{repo_list}

## Verification
When finished, run `{poulpe} doctor` to confirm the service map pages and commit stamps are detected cleanly."#,
        project = ctx.cfg.project,
        topology = topology_s,
        root = ctx.root.display(),
        map_dir_abs = map_dir.display(),
        repo_list = if repo_lines.is_empty() {
            "- (none detected — inspect workspace and ask the user which repos/modules to map)"
                .into()
        } else {
            repo_lines.join("\n")
        },
    );

    let prompt = compose_authoring_prompt(
        ctx,
        ctx.cfg.map.prompt.as_deref(),
        ctx.cfg.map.prompt_file.as_deref(),
        default_prompt,
        ctx.cfg.map.extra_instructions.as_deref(),
        ctx.cfg.map.extra_instructions_file.as_deref(),
        &ctx.cfg.map.context_files,
        &vars,
    )?;

    let launch_opts = ForegroundLaunchOpts {
        session_tag: "map".into(),
        model: model.clone(),
        add_dirs: add_dirs.clone(),
        permissions_profile: ctx.cfg.map.permissions_profile.clone(),
        mcp_profile: ctx.cfg.map.mcp_profile.clone(),
        anchor_hint: None,
    };
    let (bin, args) = build_foreground_command(ctx, &agent_id, &launch_opts, &prompt)?;

    if opts.dry_run {
        return Ok(dry_run_lines(
            "map",
            &agent_id,
            &bin,
            model.as_deref(),
            skill,
            &add_dirs,
            &prompt,
        ));
    }

    eprintln!(
        "Launching Poulpe component mapping (`{skill}`) with `{agent_id}`{} -> {map_dir_rel}/ ...",
        model
            .as_deref()
            .map(|m| format!(" (model: {m})"))
            .unwrap_or_default()
    );
    spawn_foreground(ctx, &bin, &args, &agent_id, "map")?;

    let pages = list_md_files(&map_dir);
    if pages.is_empty() {
        Ok(vec![format!(
            "Map session ended (no files found in {}).",
            map_dir.display()
        )])
    } else {
        Ok(vec![format!(
            "Service map updated ({} file(s) in {map_dir_rel}/). Run `poulpe doctor` to inspect status.",
            pages.len()
        )])
    }
}

// --------------------------------------------------------------------------- poulpe refine

pub fn run_refine(ctx: &Ctx, opts: &RefineOpts) -> Result<Vec<String>> {
    if !ctx.cfg.refine.enabled && !opts.force {
        bail!(
            "`refine.enabled` is `false` in poulpe config (configured to skip refinement).\n\
             Run `poulpe dispatch` directly, or pass `poulpe refine --force` to run it anyway."
        );
    }

    let agent_spec = opts
        .agent
        .as_deref()
        .or(ctx.cfg.refine.agent.as_deref());
    let agent_id = resolve_agent_id(ctx, agent_spec)?;
    let model = opts
        .model
        .clone()
        .or_else(|| ctx.cfg.refine.model.clone())
        .or_else(|| ctx.cfg.agents.master_model.clone());
    let skill = ctx
        .cfg
        .refine
        .skill
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("poulpe-refine");

    let stories_dir = ctx.stories_dir();
    let stories_rel = &ctx.cfg.workspace.stories_dir;
    let map_dir_rel = &ctx.cfg.workspace.service_map_dir;
    let map_index = ctx.service_map_dir().join("index.md");
    let product_docs = ctx
        .cfg
        .workspace
        .product_docs
        .as_deref()
        .unwrap_or("(not configured)");
    let tracker_s = format!("{:?}", ctx.cfg.tracker.kind);
    let existing_stories = list_md_files(&stories_dir);
    let existing_stories_s = if existing_stories.is_empty() {
        "(none yet)".into()
    } else {
        existing_stories
            .iter()
            .rev()
            .take(15)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    };
    let topic_s = opts.topic.as_deref().unwrap_or("");
    let poulpe = poulpe_bin_string();
    let root_s = ctx.root.to_string_lossy().to_string();
    let vars = [
        ("stories_dir", stories_rel.as_str()),
        ("service_map_dir", map_dir_rel.as_str()),
        ("product_docs", product_docs),
        ("topic", topic_s),
        ("root", root_s.as_str()),
        ("poulpe", poulpe.as_str()),
        ("skill", skill),
    ];

    let topic_block = if topic_s.is_empty() {
        "Ask the user what feature or problem they want to discuss and refine.".to_string()
    } else {
        format!("User's initial request / topic:\n> {topic_s}")
    };

    let default_prompt = format!(
        r#"Invoke the `{skill}` skill and follow it.

## Refine Context
- Project: `{project}`
- Workspace root: `{root}`
- Stories / specs directory: `{stories_rel}` (recent: {existing_stories_s})
- Product docs / wiki: `{product_docs}`
- Service map index: `{map_index_state}`
- Tracker integration: `{tracker_s}`
- Next stage command after refinement: `{poulpe} dispatch`

{topic_block}"#,
        project = ctx.cfg.project,
        root = ctx.root.display(),
        map_index_state = if map_index.is_file() {
            format!("{map_dir_rel}/index.md")
        } else {
            format!("(missing — `{map_dir_rel}/index.md` not generated yet)")
        },
    );

    let prompt = compose_authoring_prompt(
        ctx,
        ctx.cfg.refine.prompt.as_deref(),
        ctx.cfg.refine.prompt_file.as_deref(),
        default_prompt,
        ctx.cfg.refine.extra_instructions.as_deref(),
        ctx.cfg.refine.extra_instructions_file.as_deref(),
        &ctx.cfg.refine.context_files,
        &vars,
    )?;

    let launch_opts = ForegroundLaunchOpts {
        session_tag: "refine".into(),
        model: model.clone(),
        add_dirs: Vec::new(),
        permissions_profile: ctx.cfg.refine.permissions_profile.clone(),
        mcp_profile: ctx.cfg.refine.mcp_profile.clone(),
        anchor_hint: None,
    };
    let (bin, args) = build_foreground_command(ctx, &agent_id, &launch_opts, &prompt)?;

    if opts.dry_run {
        return Ok(dry_run_lines(
            "refine",
            &agent_id,
            &bin,
            model.as_deref(),
            skill,
            &[],
            &prompt,
        ));
    }

    eprintln!(
        "Launching Poulpe refinement (`{skill}`) with `{agent_id}`{} ...",
        model
            .as_deref()
            .map(|m| format!(" (model: {m})"))
            .unwrap_or_default()
    );
    spawn_foreground(ctx, &bin, &args, &agent_id, "refine")?;

    Ok(vec![
        "Refine session ended. When ready to write contract & briefs, run `poulpe dispatch`."
            .into(),
    ])
}

// --------------------------------------------------------------------------- poulpe dispatch

pub fn run_dispatch(ctx: &Ctx, opts: &DispatchOpts) -> Result<Vec<String>> {
    let lane_id = opts
        .lane
        .clone()
        .or_else(|| ctx.cfg.dispatch.default_lane.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ctx.cfg.default_lane().0.to_string());
    let lane = ctx.lane_cfg(&lane_id)?;
    let contract_file = lane
        .contract_file
        .as_deref()
        .unwrap_or("contract.md")
        .to_string();

    let agent_spec = opts
        .agent
        .as_deref()
        .or(ctx.cfg.dispatch.agent.as_deref());
    let agent_id = resolve_agent_id(ctx, agent_spec)?;
    let model = opts
        .model
        .clone()
        .or_else(|| ctx.cfg.dispatch.model.clone())
        .or_else(|| ctx.cfg.agents.master_model.clone());
    let skill = ctx
        .cfg
        .dispatch
        .skill
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("poulpe-dispatch");

    let artifacts_rel = &ctx.cfg.workspace.artifacts_dir;
    let map_dir = ctx.service_map_dir();
    let map_dir_rel = &ctx.cfg.workspace.service_map_dir;
    let stories_rel = &ctx.cfg.workspace.stories_dir;
    let product_docs = ctx
        .cfg
        .workspace
        .product_docs
        .as_deref()
        .unwrap_or("(not configured)");
    let poulpe = poulpe_bin_string();
    let root_s = ctx.root.to_string_lossy().to_string();

    let discovered = ctx.discover_repos();
    let root_canon = ctx.root.canonicalize().unwrap_or_else(|_| ctx.root.clone());
    let mut add_dirs: Vec<PathBuf> = Vec::new();
    let mut repo_names = Vec::new();
    for (name, path) in &discovered {
        repo_names.push(name.clone());
        let p_canon = path.canonicalize().unwrap_or_else(|_| path.clone());
        if p_canon != root_canon && add_dirs.len() < 20 && !add_dirs.contains(path) {
            add_dirs.push(path.clone());
        }
    }

    let map_pages = list_md_files(&map_dir);
    let map_summary = if map_pages.is_empty() {
        format!("(no files in `{map_dir_rel}/` — run `{poulpe} map` or inspect repos read-only)")
    } else {
        format!("`{map_dir_rel}/`: {}", map_pages.join(", "))
    };
    let stories = list_md_files(&ctx.stories_dir());
    let stories_summary = if stories.is_empty() {
        "(none)".into()
    } else {
        stories
            .iter()
            .rev()
            .take(15)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    };

    let anchor_s = opts.anchor.as_deref().unwrap_or("");
    let input_s = opts.input.as_deref().unwrap_or("");
    let repos_csv = repo_names.join(", ");
    let vars = [
        ("anchor", anchor_s),
        ("input", input_s),
        ("lane", lane_id.as_str()),
        ("artifacts_dir", artifacts_rel.as_str()),
        ("contract_file", contract_file.as_str()),
        ("service_map_dir", map_dir_rel.as_str()),
        ("stories_dir", stories_rel.as_str()),
        ("product_docs", product_docs),
        ("repos", repos_csv.as_str()),
        ("root", root_s.as_str()),
        ("poulpe", poulpe.as_str()),
        ("skill", skill),
    ];

    let mut rules_summary = vec![
        format!(
            "contract approval gate: `status: draft` always blocked; strict `require_approved_contract={}`",
            ctx.cfg.dispatch.require_approved_contract
        ),
        format!("forbid_preclear={}", ctx.cfg.dispatch.forbid_preclear),
        format!(
            "forbid_new_branch_in_brief={}",
            ctx.cfg.git.forbid_new_branch_in_brief
        ),
    ];
    if let Some(cap) = ctx.cfg.dispatch.max_batch_size {
        rules_summary.push(format!("max_batch_size={cap}"));
    }
    if let Some(pat) = ctx
        .cfg
        .dispatch
        .requirement_id_pattern
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        rules_summary.push(format!("requirement_id_pattern=`{pat}`"));
    }

    let request_block = match (anchor_s.is_empty(), input_s.is_empty()) {
        (false, false) => format!("Target anchor: `{anchor_s}`\nInput / request:\n> {input_s}"),
        (false, true) => format!("Target anchor: `{anchor_s}`"),
        (true, false) => format!(
            "Anchor: not yet specified (agree on a clean anchor ID with the user before writing `{artifacts_rel}/<ANCHOR>/`).\nInput / request:\n> {input_s}"
        ),
        (true, true) => {
            "Ask the user what feature, story, or ticket(s) they want to dispatch, and agree on the `<ANCHOR>` ID."
                .into()
        }
    };

    let default_prompt = format!(
        r#"Invoke the `{skill}` skill and follow it.

## Dispatch Context
- Project: `{project}` (topology: `{topology:?}`, lane: `{lane_id}`)
- Workspace root: `{root}`
- Artifacts output dir: `{artifacts_rel}/<ANCHOR>/` (contract file: `{contract_display}`)
- Known repos: {repos_display}
- Hosted libraries: {libs_display}
- Service map: {map_summary}
- Recent stories (`{stories_rel}/`): {stories_summary}
- Product docs: `{product_docs}` (read relevant pages when dispatching without a refined story)
- Mechanical checks (`{poulpe} check <ANCHOR>`): {rules}

{request_block}

## Verification & Handoff
After writing the approved contract and all per-repo briefs, run `{poulpe} check <ANCHOR>` and fix every ERROR before finishing. Do not start workers yourself — tell the user how to run `{poulpe} start <ANCHOR>`."#,
        project = ctx.cfg.project,
        topology = ctx.cfg.workspace.topology,
        root = ctx.root.display(),
        contract_display = if contract_file.is_empty() {
            "(optional)"
        } else {
            &contract_file
        },
        repos_display = if repo_names.is_empty() {
            "(none detected)".into()
        } else {
            repo_names.join(", ")
        },
        libs_display = if ctx.cfg.workspace.hosted_libraries.names.is_empty() {
            "(none)".into()
        } else {
            ctx.cfg.workspace.hosted_libraries.names.join(", ")
        },
        rules = rules_summary.join("; "),
    );

    let prompt = compose_authoring_prompt(
        ctx,
        ctx.cfg.dispatch.prompt.as_deref(),
        ctx.cfg.dispatch.prompt_file.as_deref(),
        default_prompt,
        ctx.cfg.dispatch.extra_instructions.as_deref(),
        ctx.cfg.dispatch.extra_instructions_file.as_deref(),
        &ctx.cfg.dispatch.context_files,
        &vars,
    )?;

    let launch_opts = ForegroundLaunchOpts {
        session_tag: "dispatch".into(),
        model: model.clone(),
        add_dirs: add_dirs.clone(),
        permissions_profile: ctx.cfg.dispatch.permissions_profile.clone(),
        mcp_profile: ctx.cfg.dispatch.mcp_profile.clone(),
        anchor_hint: opts.anchor.clone(),
    };
    let (bin, args) = build_foreground_command(ctx, &agent_id, &launch_opts, &prompt)?;

    if opts.dry_run {
        return Ok(dry_run_lines(
            "dispatch",
            &agent_id,
            &bin,
            model.as_deref(),
            skill,
            &add_dirs,
            &prompt,
        ));
    }

    eprintln!(
        "Launching Poulpe dispatch (`{skill}`) with `{agent_id}`{} ...",
        model
            .as_deref()
            .map(|m| format!(" (model: {m})"))
            .unwrap_or_default()
    );
    spawn_foreground(ctx, &bin, &args, &agent_id, "dispatch")?;

    let mut out = Vec::new();
    if let Some(a) = opts.anchor.as_deref().filter(|s| !s.is_empty())
        && ctx.artifacts_dir(a).is_dir()
    {
        let rep = check::check_anchor(ctx, a)?;
        out.extend(rep.format_lines());
        if rep.is_ok(false) {
            out.push(format!(
                "Ready to orchestrate: run `poulpe start {a}` (or open `poulpe`)."
            ));
        }
    } else {
        out.push(
            "Dispatch session ended. Run `poulpe check <ANCHOR>` to verify briefs, then `poulpe start <ANCHOR>`."
                .into(),
        );
    }
    Ok(out)
}

// --------------------------------------------------------------------------- service-map doctor status

#[derive(Clone, Debug)]
pub struct ServiceMapEntry {
    pub repo: String,
    pub status: String,
}

/// Inspect `<service_map_dir>/` and report coverage & git commit staleness for `poulpe doctor`.
pub fn inspect_service_map(ctx: &Ctx) -> (bool, Vec<ServiceMapEntry>) {
    let dir = ctx.service_map_dir();
    let has_index = dir.join("index.md").is_file();
    let discovered = ctx.discover_repos();
    let mut entries = Vec::new();
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();

    for (name, path) in &discovered {
        seen.insert(name.clone());
        let doc = ctx.component_doc_path(name);
        if !doc.is_file() {
            entries.push(ServiceMapEntry {
                repo: name.clone(),
                status: format!("missing (run `poulpe map {name}`)"),
            });
            continue;
        }
        let text = std::fs::read_to_string(&doc).unwrap_or_default();
        let fm = front_matter(&text);
        let commit = fm.get("commit").map(|s| s.trim()).unwrap_or("");
        let updated = fm.get("updated").map(|s| s.trim()).unwrap_or("");
        if commit.is_empty() {
            let note = if updated.is_empty() {
                "present (no commit stamp)".into()
            } else {
                format!("present (updated {updated}, no commit stamp)")
            };
            entries.push(ServiceMapEntry {
                repo: name.clone(),
                status: note,
            });
            continue;
        }
        let threshold = ctx.cfg.map.stale_commits;
        match git_commits_since(path, commit) {
            Some(0) => entries.push(ServiceMapEntry {
                repo: name.clone(),
                status: format!("OK (at {commit})"),
            }),
            Some(n) if threshold > 0 && n >= threshold => entries.push(ServiceMapEntry {
                repo: name.clone(),
                status: format!(
                    "STALE ({n} commits since {commit} — run `poulpe map {name}`)"
                ),
            }),
            Some(n) => entries.push(ServiceMapEntry {
                repo: name.clone(),
                status: format!("OK ({n} commit(s) since {commit})"),
            }),
            None => entries.push(ServiceMapEntry {
                repo: name.clone(),
                status: format!("present (commit {commit} not found in repo)"),
            }),
        }
    }

    // Also list any extra pages in service-map/ (e.g. monorepo modules or hosted libraries)
    for file in list_md_files(&dir) {
        if matches!(
            file.to_ascii_lowercase().as_str(),
            "index.md" | "conventions.md" | "readme.md"
        ) {
            continue;
        }
        let stem = file.trim_end_matches(".md").to_string();
        if seen.contains(&stem) {
            continue;
        }
        let text = std::fs::read_to_string(dir.join(&file)).unwrap_or_default();
        let fm = front_matter(&text);
        let updated = fm.get("updated").map(|s| s.trim()).unwrap_or("");
        let status = if updated.is_empty() {
            "present".into()
        } else {
            format!("present (updated {updated})")
        };
        entries.push(ServiceMapEntry { repo: stem, status });
    }

    (has_index, entries)
}
