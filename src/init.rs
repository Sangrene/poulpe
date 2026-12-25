//! `poulpe init` (config + portable `.agents/skills/` + agent shims) and `poulpe doctor`.

use crate::agents::{detect_agents, resolve_agent_id};
use crate::authoring;
use crate::config::schema::{
    Config, ForgeType, LaneConfig, LaneKind, PostStageConfig, PostStageKind, Topology, TrackerType,
};
use crate::integrations::{docs, forge, tracker};
use crate::workspace::Ctx;
use anyhow::{Result, bail};
use indexmap::IndexMap;
use std::path::Path;
use std::process::Command;

const SKILL_MAP: &str = include_str!("../templates/skills/poulpe-map/SKILL.md");
const SKILL_REFINE: &str = include_str!("../templates/skills/poulpe-refine/SKILL.md");
const SKILL_DISPATCH: &str = include_str!("../templates/skills/poulpe-dispatch/SKILL.md");
const SKILL_ORCHESTRATE: &str =
    include_str!("../templates/skills/poulpe-orchestrate/SKILL.md");
const SKILL_INVESTIGATE: &str =
    include_str!("../templates/skills/poulpe-investigate/SKILL.md");
const SKILL_TRIAGE: &str = include_str!("../templates/skills/poulpe-triage/SKILL.md");

pub const BUILTIN_SKILLS: &[(&str, &str)] = &[
    ("poulpe-map", SKILL_MAP),
    ("poulpe-refine", SKILL_REFINE),
    ("poulpe-dispatch", SKILL_DISPATCH),
    ("poulpe-orchestrate", SKILL_ORCHESTRATE),
    ("poulpe-investigate", SKILL_INVESTIGATE),
    ("poulpe-triage", SKILL_TRIAGE),
];

#[derive(Clone, Copy, Debug)]
pub enum InitPreset {
    SingleRepo,
    MultiRepo,
    FullSdlc,
}

#[derive(Clone, Copy, Debug)]
pub enum InitFormat {
    Yaml,
    Json,
}

pub struct InitOpts {
    pub preset: InitPreset,
    pub format: InitFormat,
    pub project: Option<String>,
    pub force: bool,
    pub no_shims: bool,
}

pub fn init(dir: &Path, opts: &InitOpts) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let project = opts.project.clone().unwrap_or_else(|| {
        dir.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "my-project".into())
    });

    let cfg = preset_config(&project, opts.preset);
    let (cfg_name, serialized) = match opts.format {
        InitFormat::Yaml => ("poulpe.yaml", serde_yaml::to_string(&cfg)?),
        InitFormat::Json => ("poulpe.json", serde_json::to_string_pretty(&cfg)?),
    };
    let cfg_path = dir.join(cfg_name);
    if cfg_path.exists() && !opts.force {
        bail!(
            "{} already exists (use --force to overwrite)",
            cfg_path.display()
        );
    }
    std::fs::write(&cfg_path, serialized)?;
    out.push(format!("wrote {}", cfg_path.display()));

    // Write canonical portable skills under `.agents/skills/` (Antigravity, Codex, Claude, Cursor)
    out.extend(sync_skills(dir, opts.force, opts.no_shims)?);

    // Ensure AGENTS.md references Poulpe
    let agents_md = dir.join("AGENTS.md");
    let section = "\n## Poulpe Orchestrator\n\n\
This workspace uses [Poulpe](poulpe.yaml) to coordinate multi-session AI workflows.\n\
Shared skills live in `.agents/skills/` (`poulpe-map`, `poulpe-refine`, `poulpe-dispatch`, `poulpe-orchestrate`, `poulpe-investigate`, `poulpe-triage`).\n\
Run `poulpe doctor` to check available agents and integrations, `poulpe map` to map components, `poulpe dispatch` to draft contracts & briefs, or `poulpe` to open the dashboard.\n";
    if !agents_md.exists() {
        std::fs::write(&agents_md, format!("# Project Instructions\n{section}"))?;
        out.push(format!("wrote {}", agents_md.display()));
    } else {
        let existing = std::fs::read_to_string(&agents_md)?;
        if !existing.contains("## Poulpe Orchestrator") {
            std::fs::write(&agents_md, format!("{existing}{section}"))?;
            out.push(format!("updated {}", agents_md.display()));
        }
    }

    // Create cross-agent discovery shims (following the buddy-frontend convention)
    if !opts.no_shims {
        let claude_dir = dir.join(".claude");
        std::fs::create_dir_all(&claude_dir)?;
        let claude_md = claude_dir.join("CLAUDE.md");
        if !claude_md.exists() {
            std::fs::write(&claude_md, "# Project instructions\n\n@../AGENTS.md\n")?;
            out.push(format!("wrote {}", claude_md.display()));
        }
        let copilot_md = dir.join(".github/copilot-instructions.md");
        if !copilot_md.exists() {
            if let Some(parent) = copilot_md.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(
                &copilot_md,
                "Read and follow `AGENTS.md` and the shared skills in `.agents/skills/`.\n",
            )?;
            out.push(format!("wrote {}", copilot_md.display()));
        }
    }

    out.push("done! Run `poulpe doctor` to verify your setup, `poulpe map` to map components, or `poulpe` to open the dashboard.".into());
    Ok(out)
}

/// Install or refresh Poulpe's built-in skills under `.agents/skills/` without touching `poulpe.yaml`
/// or user-defined custom skills.
pub fn sync_skills(dir: &Path, force: bool, no_shims: bool) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for &(name, content) in BUILTIN_SKILLS {
        let p = dir.join(".agents/skills").join(name).join("SKILL.md");
        if !p.exists() {
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&p, content)?;
            out.push(format!("wrote {}", p.display()));
        } else if force {
            let existing = std::fs::read_to_string(&p).unwrap_or_default();
            if existing != content {
                std::fs::write(&p, content)?;
                out.push(format!("updated {}", p.display()));
            } else {
                out.push(format!("up-to-date {}", p.display()));
            }
        } else {
            out.push(format!("kept existing {} (use --force to overwrite)", p.display()));
        }
    }
    if !no_shims {
        let claude_dir = dir.join(".claude");
        let claude_skills = claude_dir.join("skills");
        if !claude_skills.exists() && !claude_skills.is_symlink() {
            std::fs::create_dir_all(&claude_dir)?;
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink("../.agents/skills", &claude_skills)?;
                out.push(format!(
                    "linked {} -> ../.agents/skills",
                    claude_skills.display()
                ));
            }
        }
    }
    Ok(out)
}

/// Report built-in skills status and configured authoring overrides.
pub fn list_skills(ctx: &Ctx) -> Vec<String> {
    let mut out = Vec::new();
    out.push("Built-in skills (.agents/skills/):".into());
    for &(name, content) in BUILTIN_SKILLS {
        let p = ctx.root.join(".agents/skills").join(name).join("SKILL.md");
        let status = match std::fs::read_to_string(&p) {
            Ok(cur) if cur == content => "installed (up to date)",
            Ok(_) => "installed (modified locally — run `poulpe skills sync --force` to reset)",
            Err(_) => "missing (run `poulpe skills sync`)",
        };
        out.push(format!("  - {:<20} {status}", name));
    }
    out.push(String::new());
    out.push("Configured authoring skills & extensions:".into());
    let describe = |label: &str,
                    enabled: Option<bool>,
                    skill: Option<&str>,
                    default_skill: &str,
                    has_prompt: bool,
                    has_extra: bool| {
        let active = skill.filter(|s| !s.is_empty()).unwrap_or(default_skill);
        let mut tags = Vec::new();
        if enabled == Some(false) {
            tags.push("disabled");
        }
        if has_prompt {
            tags.push("custom prompt override");
        } else if active != default_skill {
            tags.push("custom skill override");
        }
        if has_extra {
            tags.push("extended");
        }
        let suffix = if tags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", tags.join(", "))
        };
        format!("  - {:<12} skill={active}{suffix}", label)
    };
    out.push(describe(
        "map",
        None,
        ctx.cfg.map.skill.as_deref(),
        "poulpe-map",
        ctx.cfg.map.prompt.is_some() || ctx.cfg.map.prompt_file.is_some(),
        ctx.cfg.map.extra_instructions.is_some()
            || ctx.cfg.map.extra_instructions_file.is_some()
            || !ctx.cfg.map.context_files.is_empty(),
    ));
    out.push(describe(
        "refine",
        Some(ctx.cfg.refine.enabled),
        ctx.cfg.refine.skill.as_deref(),
        "poulpe-refine",
        ctx.cfg.refine.prompt.is_some() || ctx.cfg.refine.prompt_file.is_some(),
        ctx.cfg.refine.extra_instructions.is_some()
            || ctx.cfg.refine.extra_instructions_file.is_some()
            || !ctx.cfg.refine.context_files.is_empty(),
    ));
    out.push(describe(
        "dispatch",
        None,
        ctx.cfg.dispatch.skill.as_deref(),
        "poulpe-dispatch",
        ctx.cfg.dispatch.prompt.is_some() || ctx.cfg.dispatch.prompt_file.is_some(),
        ctx.cfg.dispatch.extra_instructions.is_some()
            || ctx.cfg.dispatch.extra_instructions_file.is_some()
            || !ctx.cfg.dispatch.context_files.is_empty(),
    ));
    out
}

fn preset_config(project: &str, preset: InitPreset) -> Config {
    let mut cfg = Config {
        project: project.into(),
        ..Config::default()
    };
    match preset {
        InitPreset::SingleRepo => {
            cfg.workspace.topology = Topology::Worktrees;
            cfg.workspace.artifacts_dir = ".poulpe-briefs".into();
            cfg.forge.kind = ForgeType::None;
            cfg.tracker.kind = TrackerType::None;
            cfg.refine.enabled = false;
            if let Some(f) = cfg.lanes.get_mut("feature") {
                f.label = "Tasks".into();
                f.post_stages = vec![PostStageConfig {
                    id: "retro".into(),
                    kind: PostStageKind::Retro,
                    ..Default::default()
                }];
            }
        }
        InitPreset::MultiRepo => {
            cfg.workspace.topology = Topology::SiblingRepos;
            cfg.forge.kind = ForgeType::Github;
            if let Some(f) = cfg.lanes.get_mut("feature") {
                f.post_stages = vec![
                    PostStageConfig {
                        id: "merged".into(),
                        kind: PostStageKind::MergeWait,
                        ..Default::default()
                    },
                    PostStageConfig {
                        id: "retro".into(),
                        kind: PostStageKind::Retro,
                        requires_stages: vec!["merged".into()],
                        ..Default::default()
                    },
                ];
            }
        }
        InitPreset::FullSdlc => {
            cfg.workspace.topology = Topology::SiblingRepos;
            cfg.forge.kind = ForgeType::Github;
            let mut lanes = IndexMap::new();
            let mut feature = LaneConfig::default_dag();
            feature.post_stages = vec![
                PostStageConfig {
                    id: "merged".into(),
                    kind: PostStageKind::MergeWait,
                    ..Default::default()
                },
                PostStageConfig {
                    id: "retro".into(),
                    kind: PostStageKind::Retro,
                    requires_stages: vec!["merged".into()],
                    ..Default::default()
                },
            ];
            lanes.insert("feature".into(), feature);

            let bug = LaneConfig {
                label: "Bugs".into(),
                kind: LaneKind::Staged,
                shortcut: Some('b'),
                master_prompt: Some(
                    "Invoke the poulpe-investigate skill for bug {anchor} and follow it.".into(),
                ),
                pool_mode_prompt: Some(
                    "Invoke the poulpe-investigate skill for bug {anchor} in pool mode for run {run} and follow it."
                        .into(),
                ),
                gate_file: Some("investigation.md".into()),
                closed_verdicts: vec![
                    "already-fixed".into(),
                    "works-as-designed".into(),
                    "duplicate".into(),
                    "cannot-reproduce".into(),
                ],
                waiting_verdicts: vec!["needs-info".into(), "needs-decision".into()],
                actionable_verdicts: vec!["bug".into()],
                post_stages: vec![
                    PostStageConfig {
                        id: "merged".into(),
                        kind: PostStageKind::MergeWait,
                        ..Default::default()
                    },
                    PostStageConfig {
                        id: "retro".into(),
                        kind: PostStageKind::Retro,
                        requires_stages: vec!["merged".into()],
                        ..Default::default()
                    },
                ],
                ..LaneConfig::default_dag()
            };
            lanes.insert("bug".into(), bug);

            let triage = LaneConfig {
                label: "Triage".into(),
                kind: LaneKind::Pool,
                shortcut: Some('t'),
                run_prefix: Some("TRIAGE-%Y%m%d".into()),
                runs_dir: Some("triage".into()),
                manifest_file: "tickets.json".into(),
                report_file: "triage.md".into(),
                child_lane: Some("bug".into()),
                default_parallel: 3,
                master_prompt: Some(
                    "Invoke the poulpe-triage skill for run {anchor} and follow it.".into(),
                ),
                ..LaneConfig::default_dag()
            };
            lanes.insert("triage".into(), triage);
            cfg.lanes = lanes;
            cfg.dispatch.max_batch_size = Some(4);
        }
    }
    cfg
}

pub fn doctor(ctx: &Ctx) -> Vec<String> {
    let mut out = Vec::new();
    out.push(format!("Workspace root : {}", ctx.root.display()));
    out.push(format!(
        "Config file    : {}",
        ctx.config_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(defaults)".into())
    ));
    out.push(format!("Project        : {}", ctx.cfg.project));
    out.push(format!("tmux session   : {}", ctx.cfg.tmux_session()));
    out.push(format!("Topology       : {:?}", ctx.cfg.workspace.topology));
    out.push(format!("State dir      : {}", ctx.state_root().display()));

    // Check tmux
    let tmux_v = Command::new("tmux")
        .arg("-V")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "NOT FOUND".into());
    out.push(format!("tmux           : {tmux_v}"));

    // Check agents & models
    out.push(String::new());
    out.push("Agents:".into());
    let resolved = resolve_agent_id(ctx, None).unwrap_or_else(|e| format!("error: {e}"));
    out.push(format!(
        "  default spec : {} -> resolved: {resolved}",
        ctx.cfg.agents.default
    ));
    out.push(format!(
        "  master model : {}",
        ctx.cfg
            .agents
            .master_model
            .as_deref()
            .unwrap_or("(agent default)")
    ));
    out.push(format!(
        "  worker model : {}",
        ctx.cfg
            .agents
            .worker_model
            .as_deref()
            .unwrap_or("(agent default)")
    ));
    if !ctx.cfg.agents.models_by_repo.is_empty() {
        out.push("  models/repo  :".into());
        for (repo, m) in &ctx.cfg.agents.models_by_repo {
            out.push(format!("    - {repo}: {m}"));
        }
    }
    for (repo, rc) in &ctx.cfg.workspace.repos {
        if let Some(m) = &rc.model {
            out.push(format!("    - {repo} (workspace.repos): {m}"));
        }
    }
    for d in detect_agents(ctx) {
        let status = match &d.found_path {
            Some(p) => format!("OK ({})", p.display()),
            None => "missing".into(),
        };
        let hooks = if d.native_hooks { "hooks" } else { "heuristic" };
        out.push(format!(
            "  - {:<12} bin={:<10} [{:<9}] {status}",
            d.id, d.binary, hooks
        ));
    }

    // Check lanes
    out.push(String::new());
    out.push("Lanes:".into());
    for (id, lane) in &ctx.cfg.lanes {
        let stages: Vec<&str> = lane.post_stages.iter().map(|s| s.id.as_str()).collect();
        out.push(format!(
            "  - {:<12} kind={:?} label={:?} post_stages={stages:?}",
            id, lane.kind, lane.label
        ));
    }

    // Check integrations
    out.push(String::new());
    out.push("Integrations:".into());
    let forge_me = forge::me(ctx).unwrap_or_else(|| "-".into());
    out.push(format!(
        "  forge        : {:?} (user: {forge_me})",
        ctx.cfg.forge.kind
    ));
    let tracker_me = tracker::me(ctx).unwrap_or_else(|| "-".into());
    out.push(format!(
        "  tracker      : {:?} (user: {tracker_me})",
        ctx.cfg.tracker.kind
    ));
    out.push(format!(
        "  docs_sync    : {:?} (enabled={})",
        ctx.cfg.docs_sync.kind,
        docs::enabled(ctx)
    ));
    out.push(format!("  retro        : enabled={}", ctx.cfg.retro.enabled));

    // Check authoring & service map
    out.push(String::new());
    out.push("Authoring:".into());
    out.push(format!(
        "  map          : skill={} (dir: {}, stale_commits={})",
        ctx.cfg.map.skill.as_deref().unwrap_or("poulpe-map"),
        ctx.cfg.workspace.service_map_dir,
        ctx.cfg.map.stale_commits
    ));
    out.push(format!(
        "  refine       : enabled={}, skill={} (stories_dir: {})",
        ctx.cfg.refine.enabled,
        ctx.cfg.refine.skill.as_deref().unwrap_or("poulpe-refine"),
        ctx.cfg.workspace.stories_dir
    ));
    out.push(format!(
        "  dispatch     : skill={}, require_approved_contract={}, forbid_preclear={}",
        ctx.cfg.dispatch.skill.as_deref().unwrap_or("poulpe-dispatch"),
        ctx.cfg.dispatch.require_approved_contract,
        ctx.cfg.dispatch.forbid_preclear
    ));

    out.push(String::new());
    let (has_index, map_entries) = authoring::inspect_service_map(ctx);
    out.push(format!(
        "Service map ({}/):",
        ctx.cfg.workspace.service_map_dir
    ));
    out.push(format!(
        "  index.md     : {}",
        if has_index {
            "OK"
        } else {
            "missing (run `poulpe map`)"
        }
    ));
    for entry in map_entries {
        out.push(format!("  - {:<24} {}", entry.repo, entry.status));
    }

    out
}
