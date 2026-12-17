//! Generic post-stage pipeline runner (`merge_wait`, `worker_session`, `retro`, `command`).

use crate::agents::{LaunchSpec, driver_for, resolve_agent_id};
use crate::config::schema::{LaneConfig, PostStageConfig, PostStageKind};
use crate::config::{resolve_mcp, resolve_permissions, template};
use crate::engine::actions::{all_done, next_stage_after, open_session, stage_cmd_hint};
use crate::engine::plan::Snapshot;
use crate::engine::tmux::Tmux;
use crate::integrations::forge::{self, PrState};
use crate::integrations::{retro, tracker};
use crate::workspace::Ctx;
use crate::workspace::brief::load_briefs;
use crate::workspace::state::{receipts, save_state, stage_skipped};
use anyhow::{Context, Result, bail};
use indexmap::IndexMap;
use std::process::Command;

/// Collect each non-library repo's latest PR URL from done receipts.
pub fn anchor_prs(ctx: &Ctx, anchor: &str) -> Result<Vec<(String, Option<String>)>> {
    let briefs = load_briefs(ctx, anchor)?;
    let rc = receipts(ctx, anchor);
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    for b in briefs.values().filter(|b| !ctx.cfg.is_hosted_library(&b.repo)) {
        if out.iter().any(|(r, _)| r == &b.repo) {
            continue;
        }
        let url = briefs
            .values()
            .filter(|o| o.repo == b.repo)
            .filter_map(|o| rc.get(&o.stem))
            .filter(|r| {
                r.status == "done" && r.pr.as_deref().is_some_and(forge::is_pr_url)
            })
            .max_by(|a, b| a.at.cmp(&b.at))
            .and_then(|r| r.pr.clone());
        out.push((b.repo.clone(), url));
    }
    Ok(out)
}

pub fn pr_states(ctx: &Ctx, anchor: &str) -> Result<Vec<PrState>> {
    Ok(anchor_prs(ctx, anchor)?
        .into_iter()
        .map(|(repo, url)| {
            let (state, detail) = match url.as_deref().map(|u| forge::pr_state(ctx, u)) {
                None => ("NONE".into(), "no done receipt with a PR URL".into()),
                Some(Ok((st, merge))) => (st, merge),
                Some(Err(e)) => ("ERROR".into(), e.to_string()),
            };
            PrState {
                repo,
                url,
                state,
                detail,
            }
        })
        .collect())
}

pub fn all_merged(prs: &[PrState]) -> bool {
    !prs.is_empty() && prs.iter().all(|p| p.state == "MERGED")
}

/// Run a configured post-stage by ID (`poulpe stage <stage_id> <anchor>`).
pub fn run_stage(
    ctx: &Ctx,
    stage_id: &str,
    anchor: &str,
    wait: bool,
    force: bool,
    timeout_override: Option<u64>,
) -> Result<Vec<String>> {
    let lane_id = ctx.lane_of_anchor(anchor);
    let lane = ctx.lane_cfg(&lane_id)?.clone();
    let Some(stage) = lane.post_stages.iter().find(|s| s.id == stage_id).cloned() else {
        let available: Vec<&str> = lane.post_stages.iter().map(|s| s.id.as_str()).collect();
        bail!(
            "lane `{lane_id}` has no post-stage `{stage_id}` (configured: {available:?})"
        );
    };

    if stage_skipped(ctx, anchor, &stage) && !force {
        bail!(
            "{anchor}: stage `{stage_id}` is skipped by its `skip_if` rule (use --force to override)"
        );
    }

    match stage.kind {
        PostStageKind::MergeWait => {
            run_merge_wait(ctx, anchor, &lane, &stage, wait, timeout_override)
        }
        PostStageKind::WorkerSession => {
            run_worker_session(ctx, anchor, &lane_id, &lane, &stage, force)
        }
        PostStageKind::Retro => retro::run(ctx, anchor),
        PostStageKind::Command => run_command_stage(ctx, anchor, &stage),
    }
}

fn run_merge_wait(
    ctx: &Ctx,
    anchor: &str,
    lane: &LaneConfig,
    stage: &PostStageConfig,
    wait: bool,
    timeout_override: Option<u64>,
) -> Result<Vec<String>> {
    let snap = Snapshot::load(ctx, anchor)?;
    if wait && !all_done(&snap) {
        bail!("{anchor}: not every brief has a done receipt yet, so there is no merge to wait for");
    }
    let timeout = timeout_override.unwrap_or(stage.timeout_seconds.max(60));
    let poll = stage.poll_seconds.max(5);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(timeout);

    loop {
        let prs = pr_states(ctx, anchor)?;
        let settled = all_merged(&prs)
            || prs
                .iter()
                .any(|p| matches!(p.state.as_str(), "CLOSED" | "NONE"));
        if !wait || settled {
            let mut out = format_merge_lines(ctx, anchor, lane, stage, &prs);
            if all_merged(&prs)
                && let Some(at) = &ctx.cfg.tracker.auto_transition
                && let Some(target) = &at.on_all_merged
            {
                out.extend(tracker::follow_transition(ctx, anchor, target));
            }
            return Ok(out);
        }
        if std::time::Instant::now() >= end {
            let mut out = format_merge_lines(ctx, anchor, lane, stage, &prs);
            out.push("timeout: not every PR is merged yet".into());
            return Ok(out);
        }
        std::thread::sleep(std::time::Duration::from_secs(poll));
    }
}

fn format_merge_lines(
    ctx: &Ctx,
    anchor: &str,
    lane: &LaneConfig,
    stage: &PostStageConfig,
    prs: &[PrState],
) -> Vec<String> {
    let mut out: Vec<String> = prs
        .iter()
        .map(|p| {
            let detail = if p.state == "MERGED" {
                p.detail.chars().take(10).collect()
            } else {
                p.detail.clone()
            };
            format!(
                "{:<28} {:<7} {}  {detail}",
                p.repo,
                p.state,
                p.url.as_deref().unwrap_or("-")
            )
            .trim_end()
            .to_string()
        })
        .collect();

    if all_merged(prs) {
        match next_stage_after(ctx, anchor, lane, Some(&stage.id)) {
            Some(next) => out.push(format!(
                "ALL MERGED: every PR of {anchor} is merged. Next stage ({}): {}.",
                next.id,
                stage_cmd_hint(anchor, next)
            )),
            None => out.push(format!("ALL MERGED: every PR of {anchor} is merged.")),
        }
    }
    for p in prs {
        match p.state.as_str() {
            "CLOSED" => out.push(format!(
                "PR CLOSED {}: {} was closed without merging: ask the human.",
                p.repo,
                p.url.as_deref().unwrap_or("-")
            )),
            "NONE" => out.push(format!(
                "NO PR {}: no done receipt carries a PR URL: ask the human.",
                p.repo
            )),
            _ => {}
        }
    }
    out
}

fn run_worker_session(
    ctx: &Ctx,
    anchor: &str,
    lane_id: &str,
    lane: &LaneConfig,
    stage: &PostStageConfig,
    force: bool,
) -> Result<Vec<String>> {
    let snap = Snapshot::load(ctx, anchor)?;
    let mut st = snap.state.clone();
    let who = stage.id.clone();
    let stem = stage
        .receipt_stem
        .clone()
        .unwrap_or_else(|| stage.id.clone());
    let repo = stage
        .repo
        .as_deref()
        .context("worker_session stage missing `repo`")?;

    let tmux = Tmux::new(ctx);
    if let Some(p) = st.workers.get(&who) {
        if tmux.alive(p) {
            bail!("{anchor} already has a `{who}` session: use `poulpe peek {anchor} {who}`");
        }
        bail!("the `{who}` session of {anchor} is closed: run `poulpe reopen {anchor}`");
    }
    if !all_done(&snap) && !force {
        bail!("{anchor}: not every brief has a done receipt yet (use --force on human say-so)");
    }
    if snap
        .receipts
        .get(&stem)
        .is_some_and(|r| r.status == "done")
        && !force
    {
        bail!("{anchor}: stage `{who}` already has a done receipt (use --force to re-run)");
    }

    // Check required predecessor stages
    let mut prs_cache: Option<Vec<PrState>> = None;
    for req_id in &stage.requires_stages {
        if let Some(req_st) = lane.post_stages.iter().find(|s| &s.id == req_id) {
            if stage_skipped(ctx, anchor, req_st) {
                continue;
            }
            match req_st.kind {
                PostStageKind::MergeWait => {
                    let prs = pr_states(ctx, anchor)?;
                    if !all_merged(&prs) && !force {
                        let mut msg = vec![format!(
                            "{anchor}: required stage `{req_id}` not satisfied (not every PR is merged; use --force on human say-so):"
                        )];
                        msg.extend(format_merge_lines(ctx, anchor, lane, req_st, &prs));
                        bail!("{}", msg.join("\n"));
                    }
                    prs_cache = Some(prs);
                }
                PostStageKind::WorkerSession => {
                    let req_stem = req_st.receipt_stem.as_deref().unwrap_or(&req_st.id);
                    if !snap
                        .receipts
                        .get(req_stem)
                        .is_some_and(|r| r.status == "done")
                        && !force
                    {
                        bail!(
                            "{anchor}: required stage `{req_id}` has no done receipt yet (use --force on human say-so)"
                        );
                    }
                }
                _ => {}
            }
        }
    }

    let prs = match prs_cache {
        Some(p) => p,
        None => pr_states(ctx, anchor).unwrap_or_default(),
    };
    let prs_list: String = prs
        .iter()
        .map(|p| {
            format!(
                "- {}: {} ({}{})",
                p.repo,
                p.url.as_deref().unwrap_or("no PR"),
                p.state.to_lowercase(),
                if p.state == "MERGED" {
                    format!(", merge commit {}", p.detail)
                } else {
                    String::new()
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let dir = ctx.find_repo(repo)?;
    let artifacts = ctx.artifacts_dir(anchor);
    let artifacts_s = artifacts.to_string_lossy().into_owned();
    let root_s = ctx.root.to_string_lossy().into_owned();
    let poulpe = ctx.self_cmd();
    let tpl = template::stage_session_prompt(&ctx.root, stage)?;
    let prompt = template::fill(
        &tpl,
        &[
            ("anchor", anchor),
            ("stage_id", &stage.id),
            ("receipt_stem", &stem),
            ("briefs", &artifacts_s),
            ("prs", &prs_list),
            ("poulpe", &poulpe),
            ("orch", &poulpe),
        ],
    );
    let seed_file = ctx.state_dir(anchor).join(format!("{who}.seed.md"));
    std::fs::write(&seed_file, &prompt)?;

    let vars = [
        ("anchor", anchor),
        ("run", st.pool_run.as_str()),
        ("root", root_s.as_str()),
        ("artifacts_dir", artifacts_s.as_str()),
    ];
    let (allow, deny) = match stage.permissions_profile.as_deref() {
        Some(name) => resolve_permissions(&ctx.cfg, name, &vars)?,
        None => (Vec::new(), Vec::new()),
    };
    let mcp_servers = match stage.mcp_profile.as_deref() {
        Some(name) => resolve_mcp(&ctx.cfg, name, &vars)?,
        None => IndexMap::new(),
    };

    let agent_spec = stage
        .agent
        .as_deref()
        .map(String::from)
        .unwrap_or_else(|| ctx.cfg.resolve_worker_agent_spec(repo, Some(&st.agent)));
    let agent = resolve_agent_id(ctx, Some(&agent_spec))?;
    let model = ctx.cfg.resolve_stage_model(
        lane_id,
        stage.model.as_deref(),
        repo,
        st.worker_model.as_deref(),
    );

    let spec = LaunchSpec {
        anchor: anchor.into(),
        who: who.clone(),
        is_master: false,
        cwd: dir.clone(),
        model: model.clone(),
        add_dirs: vec![artifacts],
        allow_permissions: allow,
        deny_permissions: deny,
        mcp_servers,
        seed_file,
        seed_prompt: prompt,
        status_line_cmd: None,
    };
    let drv = driver_for(ctx, &agent)?;
    let cmd = drv.build_launch_cmd(ctx, &spec)?;

    let _ = std::fs::remove_file(
        ctx.state_dir(anchor)
            .join("receipts")
            .join(format!("{stem}.json")),
    );
    let pane = open_session(ctx, anchor, &who, &dir, &cmd, &agent, true)?;
    st.workers.insert(who.clone(), pane);
    st.worker_agents.insert(who.clone(), agent.clone());
    if let Some(m) = &model {
        st.worker_models.insert(who.clone(), m.clone());
    }
    save_state(ctx, anchor, &st)?;

    let model_note = model
        .as_deref()
        .map(|m| format!(", model={m}"))
        .unwrap_or_default();
    Ok(vec![format!(
        "spawned stage `{who}` for {anchor} (repo={repo}, agent={agent}{model_note}, tmux window {anchor}/{who})"
    )])
}

fn run_command_stage(ctx: &Ctx, anchor: &str, stage: &PostStageConfig) -> Result<Vec<String>> {
    if stage.command.is_empty() {
        bail!("command stage `{}` has empty command", stage.id);
    }
    let root_s = ctx.root.to_string_lossy().to_string();
    let artifacts_s = ctx.artifacts_dir(anchor).to_string_lossy().to_string();
    let rendered: Vec<String> = stage
        .command
        .iter()
        .map(|a| {
            template::fill(
                a,
                &[
                    ("anchor", anchor),
                    ("root", &root_s),
                    ("artifacts_dir", &artifacts_s),
                ],
            )
        })
        .collect();
    let cwd = stage
        .cwd
        .as_deref()
        .map(|c| ctx.resolve_rel(c))
        .unwrap_or_else(|| ctx.root.clone());
    let out = Command::new(&rendered[0])
        .args(&rendered[1..])
        .current_dir(&cwd)
        .output()
        .with_context(|| format!("run stage `{}` command {}", stage.id, rendered[0]))?;
    let mut lines: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(String::from)
        .collect();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!(
            "stage `{}` failed (exit {:?}): {}",
            stage.id,
            out.status.code(),
            err
        );
    }
    if lines.is_empty() {
        lines.push(format!("stage `{}` completed", stage.id));
    }
    Ok(lines)
}
