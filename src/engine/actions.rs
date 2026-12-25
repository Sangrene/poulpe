//! Core orchestrator actions: start, send, say, peek, branch, reopen, hook, pr-sync, report, wait.

use crate::agents::{LaunchSpec, driver_for, resolve_agent_id};
use crate::config::schema::{LaneConfig, LaneKind, PostStageConfig, PostStageKind};
use crate::config::{resolve_mcp, resolve_permissions, template};
use crate::engine::check;
use crate::engine::plan::{ATTENTION_LABELS, Snapshot, WorkerRow, analyse, resolve_exec, worker_rows};
use crate::engine::tmux::Tmux;
use crate::integrations::{docs, forge, tracker};
use crate::workspace::brief::{load_briefs, new_branch_demand, preclear_demand};
use crate::workspace::state::{
    Live, Receipt, State, has_state, live, load_state, receipts, save_state, stage_skipped,
    write_json,
};
use crate::workspace::{Ctx, now_iso, now_ts, sh_quote};
use anyhow::{Result, bail};
use indexmap::IndexMap;
use regex::Regex;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const MASTER: &str = "master";

pub fn window_name(anchor: &str, who: &str) -> String {
    format!("{anchor}/{who}")
}

pub fn clear_live(ctx: &Ctx, anchor: &str, who: &str) {
    let _ = std::fs::remove_file(
        ctx.state_dir(anchor)
            .join("live")
            .join(format!("{who}.json")),
    );
}

pub fn session_id_of(ctx: &Ctx, anchor: &str, who: &str) -> Option<String> {
    live(ctx, anchor).remove(who).and_then(|l| l.session)
}

/// Open an interactive agent session in its own tmux window, writing trust warning if needed.
pub fn open_session(
    ctx: &Ctx,
    anchor: &str,
    who: &str,
    cwd: &Path,
    cmd: &str,
    driver_id: &str,
    first: bool,
) -> Result<String> {
    clear_live(ctx, anchor, who);
    let pane = Tmux::new(ctx).new_window(&window_name(anchor, who), &cwd.to_string_lossy(), cmd)?;
    if first
        && let Ok(drv) = driver_for(ctx, driver_id)
        && let Some(warn) = drv.preflight_trust_warning(ctx, cwd)
    {
        let live_st = Live {
            state: "needs_input".into(),
            detail: warn,
            event: "TrustDialog".into(),
            at: now_iso(),
            session: None,
        };
        let _ = write_json(
            &ctx.state_dir(anchor)
                .join("live")
                .join(format!("{who}.json")),
            &live_st,
        );
    }
    Ok(pane)
}

fn profile_vars<'a>(
    _ctx: &'a Ctx,
    anchor: &'a str,
    run: &'a str,
    root_s: &'a str,
    artifacts_s: &'a str,
) -> Vec<(&'a str, &'a str)> {
    vec![
        ("anchor", anchor),
        ("run", run),
        ("root", root_s),
        ("artifacts_dir", artifacts_s),
        ("poulpe", "poulpe"),
    ]
}

fn build_master_spec(
    ctx: &Ctx,
    anchor: &str,
    lane_id: &str,
    lane: &LaneConfig,
    st: &State,
) -> Result<LaunchSpec> {
    let pool_run = if st.pool_run.is_empty() {
        None
    } else {
        Some(st.pool_run.as_str())
    };
    let prompt = template::lane_master_prompt(&ctx.root, lane_id, lane, anchor, pool_run)?;
    let seed_file = ctx.state_dir(anchor).join("master.seed.md");
    std::fs::create_dir_all(ctx.state_dir(anchor))?;
    std::fs::write(&seed_file, &prompt)?;

    let root_s = ctx.root.to_string_lossy().to_string();
    let artifacts_s = ctx.artifacts_dir(anchor).to_string_lossy().to_string();
    let vars = profile_vars(ctx, anchor, &st.pool_run, &root_s, &artifacts_s);

    let perm_profile = if pool_run.is_some() {
        lane.pool_permissions_profile
            .as_deref()
            .or(lane.permissions_profile.as_deref())
    } else {
        lane.permissions_profile.as_deref()
    };
    let (allow, deny) = match perm_profile {
        Some(name) => resolve_permissions(&ctx.cfg, name, &vars)?,
        None => (Vec::new(), Vec::new()),
    };

    // Pool-mode child sessions intentionally do not receive interactive MCP servers (e.g. browser).
    let mcp_servers = if pool_run.is_none()
        && let Some(mcp_name) = lane.mcp_profile.as_deref()
    {
        resolve_mcp(&ctx.cfg, mcp_name, &vars)?
    } else {
        IndexMap::new()
    };

    let model = ctx
        .cfg
        .resolve_master_model(lane_id, st.master_model.as_deref());
    let status_line_cmd = Some(format!("{} line {}", ctx.self_cmd(), sh_quote(anchor)));

    Ok(LaunchSpec {
        anchor: anchor.into(),
        who: MASTER.into(),
        is_master: true,
        cwd: ctx.root.clone(),
        model,
        add_dirs: Vec::new(),
        allow_permissions: allow,
        deny_permissions: deny,
        mcp_servers,
        seed_file,
        seed_prompt: prompt,
        status_line_cmd,
    })
}

// --------------------------------------------------------------------------- start

#[derive(Clone, Debug, Default)]
pub struct StartOpts {
    pub lane: Option<String>,
    pub agent: Option<String>,
    pub master_model: Option<String>,
    pub worker_model: Option<String>,
    pub hosts: Vec<String>,
    pub pool_run: Option<String>,
}

pub fn start(ctx: &Ctx, anchor: &str, opts: &StartOpts) -> Result<Vec<String>> {
    let lane_id = match &opts.lane {
        Some(l) if !l.is_empty() => l.clone(),
        _ => ctx.lane_of_anchor(anchor),
    };
    let lane = ctx.lane_cfg(&lane_id)?.clone();
    if lane.kind == LaneKind::Pool && opts.pool_run.is_none() {
        bail!(
            "lane `{lane_id}` is a pool lane: start it with `poulpe pool {lane_id} start` or reopen with `poulpe reopen {anchor}`"
        );
    }

    // Optional tracker key pattern & issue-type validation
    if let Some(pat) = &ctx.cfg.tracker.key_pattern
        && !pat.is_empty()
        && !lane.allowed_tracker_types.is_empty()
        && let Ok(re) = Regex::new(pat)
        && !re.is_match(anchor)
    {
        bail!("anchor `{anchor}` does not match tracker.key_pattern `{pat}`");
    }
    if !lane.allowed_tracker_types.is_empty() && tracker::enabled(ctx) {
        let info =
            tracker::fetch_issues(ctx, &[anchor.to_string()]).map_err(anyhow::Error::msg)?;
        let Some(iss) = info.get(anchor) else {
            bail!("{anchor} not found in tracker");
        };
        if !lane
            .allowed_tracker_types
            .iter()
            .any(|t| t.eq_ignore_ascii_case(&iss.issue_type))
        {
            bail!(
                "{anchor} has issue type `{}`, expected one of {:?}",
                iss.issue_type,
                lane.allowed_tracker_types
            );
        }
    }

    // If taking a staged anchor out of pool mode onto full execution, close its idle pool session.
    if opts.pool_run.is_none() && lane.kind == LaneKind::Staged {
        close_pool_child_session(ctx, anchor, &lane)?;
    }

    let briefs = {
        let contract_exists = lane
            .contract_file
            .as_deref()
            .filter(|s| !s.is_empty())
            .is_some_and(|f| ctx.artifacts_dir(anchor).join(f).exists());
        if lane.kind == LaneKind::Staged && !contract_exists {
            IndexMap::new()
        } else {
            load_briefs(ctx, anchor)?
        }
    };

    let tmux = Tmux::new(ctx);
    let old = if has_state(ctx, anchor) {
        load_state(ctx, anchor)?
    } else {
        State::default()
    };
    let open: Vec<&String> = std::iter::once(&old.master)
        .chain(old.workers.values())
        .filter(|p| tmux.alive(p))
        .collect();
    if !open.is_empty() {
        bail!(
            "{anchor} already has open sessions: use `poulpe reopen {anchor}` for closed ones, or close them first"
        );
    }

    let mut hosts = old.hosts.clone();
    for h in &opts.hosts {
        let (lib, repo) = h.split_once('=').unwrap_or((h, ""));
        if !ctx.cfg.is_hosted_library(lib) || repo.is_empty() {
            bail!(
                "--host expects <library>=<service>, library one of {:?}: got {h}",
                ctx.cfg.workspace.hosted_libraries.names
            );
        }
        let key = if ctx.cfg.workspace.repo_name_normalization {
            lib.replace('-', "_")
        } else {
            lib.to_string()
        };
        hosts.insert(key, repo.into());
    }
    resolve_exec(ctx, &briefs, &hosts)?;

    let agent_spec = opts
        .agent
        .as_deref()
        .or(lane.agent.as_deref())
        .or(if !old.agent.is_empty() {
            Some(old.agent.as_str())
        } else {
            None
        });
    let resolved_agent = resolve_agent_id(ctx, agent_spec)?;
    let master_model = opts.master_model.clone().or(old.master_model.clone());
    let worker_model = opts.worker_model.clone().or(old.worker_model.clone());

    std::fs::create_dir_all(ctx.state_dir(anchor))?;
    let mut st = State {
        lane: lane_id.clone(),
        agent: resolved_agent.clone(),
        master_model,
        worker_model,
        hosts,
        branches: old.branches,
        worktrees: old.worktrees,
        pool_run: opts.pool_run.clone().unwrap_or_default(),
        ..State::default()
    };
    save_state(ctx, anchor, &st)?;

    let mut out = Vec::new();
    if let Some(msg) = docs::pull_on_start(ctx) {
        out.push(msg);
    }

    let spec = build_master_spec(ctx, anchor, &lane_id, &lane, &st)?;
    let drv = driver_for(ctx, &resolved_agent)?;
    let cmd = drv.build_launch_cmd(ctx, &spec)?;
    st.master = open_session(ctx, anchor, MASTER, &ctx.root, &cmd, &resolved_agent, true)?;
    save_state(ctx, anchor, &st)?;

    let model_note = spec
        .model
        .as_deref()
        .map(|m| format!(", model={m}"))
        .unwrap_or_default();
    out.push(format!(
        "started master for {anchor} (lane={lane_id}, agent={resolved_agent}{model_note}, tmux window {anchor}/master)"
    ));
    Ok(out)
}

fn close_pool_child_session(ctx: &Ctx, anchor: &str, lane: &LaneConfig) -> Result<()> {
    let Ok(st) = load_state(ctx, anchor) else {
        return Ok(());
    };
    let tmux = Tmux::new(ctx);
    if st.pool_run.is_empty() || !tmux.alive(&st.master) {
        return Ok(());
    }
    match receipts(ctx, anchor).get(&lane.pool_receipt_stem) {
        None => bail!(
            "{anchor} is still being processed by pool run {}: wait for its report",
            st.pool_run
        ),
        Some(r) if r.status != "done" => bail!(
            "{anchor}'s pool session is blocked ({}): retry it or close its session first",
            r.note.clone().unwrap_or_default()
        ),
        Some(_) => tmux.kill(&st.master),
    }
}

// --------------------------------------------------------------------------- send

pub struct SendOpts {
    pub stems: Vec<String>,
    pub ready: bool,
    pub force: bool,
    pub resend: bool,
}

pub fn send(ctx: &Ctx, anchor: &str, o: &SendOpts) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let snap = Snapshot::load(ctx, anchor)?;
    let lane = ctx.lane_cfg(&snap.lane_id)?.clone();
    if !o.force && !o.resend {
        check::check_contract_gate(ctx, anchor, &lane)?;
        let cycles = check::detect_cycles(&snap.briefs);
        if let Some(cyc) = cycles.first() {
            bail!(
                "dependency cycle detected in {anchor}: {} (fix `after:` or use `--force` on human say-so)",
                cyc.join(" -> ")
            );
        }
    }
    let stems: Vec<String> = if o.ready {
        analyse(ctx, &snap)?
            .into_iter()
            .filter(|r| r.ready)
            .map(|r| r.brief.stem)
            .collect()
    } else {
        o.stems.clone()
    };
    if stems.is_empty() {
        return Ok(vec!["nothing to send".into()]);
    }
    let contract_name = lane.contract_file.as_deref().unwrap_or("contract.md");
    let contract = ctx.artifacts_dir(anchor).join(contract_name);
    let tmux = Tmux::new(ctx);
    let poulpe = ctx.self_cmd();

    let worker_rules_tpl = template::worker_rules_tpl(&ctx.root, &ctx.cfg)?;
    let brief_first_tpl = template::brief_first_tpl(&ctx.root, &ctx.cfg)?;
    let brief_cont_tpl = template::brief_continue_tpl(&ctx.root, &ctx.cfg)?;
    let brief_lib_tpl = template::brief_library_tpl(&ctx.root, &ctx.cfg)?;

    for stem in stems {
        let snap = Snapshot::load(ctx, anchor)?;
        let rows = analyse(ctx, &snap)?;
        let Some(r) = rows.iter().find(|r| r.brief.stem == stem) else {
            bail!("unknown brief {stem}");
        };
        if o.ready && !r.ready {
            continue;
        }
        let resend = o.resend && r.state == "sent";
        if r.state != "pending" && !resend {
            let hint = if r.state == "sent" {
                " (use --resend to type it into the worker again)"
            } else {
                ""
            };
            bail!("{stem} already {}{hint}", r.state);
        }
        if !resend && !o.force && !r.ready {
            let why = if r.unmet.is_empty() {
                "repo has an unfinished brief".into()
            } else {
                format!("waits on {}", r.unmet.join(", "))
            };
            bail!("{stem} not ready: {why} (use --force only on the human's say-so)");
        }
        let brief_text = std::fs::read_to_string(&r.brief.path)?;
        if ctx.cfg.git.forbid_new_branch_in_brief
            && let Some(demand) = new_branch_demand(&brief_text)
            && !o.force
        {
            bail!(
                "{stem} asks for a new branch or PR ({demand:?}). One branch and one PR per repo: reword the brief, or use `poulpe branch` if the human changed the branch."
            );
        }
        if ctx.cfg.dispatch.forbid_preclear
            && let Some(pc) = preclear_demand(&brief_text)
            && !o.force
        {
            bail!(
                "{stem} attempts to pre-clear downstream verification ({pc:?}). Remove it or pass `--force` on human say-so."
            );
        }

        let mut st = snap.state;
        let branch = st
            .branches
            .get(&r.brief.repo)
            .cloned()
            .unwrap_or_else(|| r.brief.branch.clone());
        let host = r.exec.clone();
        let cont = ctx.cfg.git.one_branch_per_repo && st.branches.contains_key(&r.brief.repo);
        let base_branch = ctx.cfg.base_branch_for(&host);
        let remote = ctx.cfg.git.remote.clone();
        let path = r.brief.path.to_string_lossy().into_owned();
        let contract_s = if contract.exists() {
            contract.to_string_lossy().into_owned()
        } else {
            "(none)".into()
        };

        let mut vars: Vec<(&str, String)> = vec![
            ("ticket", r.brief.ticket.clone()),
            ("stem", stem.clone()),
            ("path", path),
            ("anchor", anchor.into()),
            ("poulpe", poulpe.clone()),
            ("orch", poulpe.clone()),
            ("stack", String::new()),
            ("repo", host.clone()),
            ("contract", contract_s),
            ("branch", branch.clone()),
            ("base_branch", base_branch),
            ("remote", remote),
            (
                "libnote",
                if r.lib {
                    "-or-branch".into()
                } else {
                    String::new()
                },
            ),
        ];
        let mut msg_tpl = if cont {
            &brief_cont_tpl
        } else {
            &brief_first_tpl
        };
        if r.lib {
            let lib = if ctx.cfg.workspace.repo_name_normalization {
                r.brief.repo.replace('-', "_")
            } else {
                r.brief.repo.clone()
            };
            let libpath = ctx.lib_path(&host, &lib)?;
            if !libpath.is_dir() {
                bail!(
                    "{} missing: install hosted library {lib} inside {host} first",
                    libpath.display()
                );
            }
            vars.push(("libpath", libpath.to_string_lossy().into_owned()));
            vars.push(("lib", lib));
            if !cont {
                msg_tpl = &brief_lib_tpl;
            }
        }
        let render = |head: &str| {
            let mut v: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (*k, v.as_str())).collect();
            v.push(("head", head));
            (template::fill(&worker_rules_tpl, &v), template::fill(msg_tpl, &v))
        };

        let worker = st.workers.get(&host).cloned();
        if resend {
            let Some(w) = worker else {
                bail!("no worker for {host}");
            };
            let (rules, m) = render("Re-sent brief.");
            tmux.type_text(&w, &format!("{rules}\n\n{m}"))?;
            out.push(format!("re-sent {stem} to {host}"));
            continue;
        }

        match worker {
            Some(w) if tmux.alive(&w) => {
                clear_live(ctx, anchor, &host);
                tmux.type_text(&w, &render("Next brief.").1)?;
                out.push(format!("sent {stem} to {host}"));
            }
            Some(_) => bail!("worker {host} is closed: run `poulpe reopen {anchor}` first"),
            None => {
                let (rules, m) = render("First brief.");
                let seed_text = format!("{rules}\n\n{m}");
                let seed_file = ctx.state_dir(anchor).join(format!("{host}.seed.md"));
                std::fs::write(&seed_file, &seed_text)?;

                let worker_agent_spec = ctx
                    .cfg
                    .resolve_worker_agent_spec(&host, Some(&st.agent));
                let worker_agent = resolve_agent_id(ctx, Some(&worker_agent_spec))?;
                let worker_model = ctx.cfg.resolve_worker_model(
                    &snap.lane_id,
                    &host,
                    st.worker_model.as_deref(),
                );
                let repo_dir = ctx.worker_dir(anchor, &host, Some(&branch))?;
                let artifacts_dir = ctx.artifacts_dir(anchor);
                let spec = LaunchSpec {
                    anchor: anchor.into(),
                    who: host.clone(),
                    is_master: false,
                    cwd: repo_dir.clone(),
                    model: worker_model.clone(),
                    add_dirs: vec![artifacts_dir],
                    allow_permissions: Vec::new(),
                    deny_permissions: Vec::new(),
                    mcp_servers: IndexMap::new(),
                    seed_file,
                    seed_prompt: seed_text,
                    status_line_cmd: None,
                };
                let drv = driver_for(ctx, &worker_agent)?;
                let cmd = drv.build_launch_cmd(ctx, &spec)?;
                let pane = open_session(ctx, anchor, &host, &repo_dir, &cmd, &worker_agent, true)?;

                st.workers.insert(host.clone(), pane);
                st.worker_agents.insert(host.clone(), worker_agent.clone());
                if let Some(m) = &worker_model {
                    st.worker_models.insert(host.clone(), m.clone());
                }
                if ctx.cfg.workspace.topology == crate::config::schema::Topology::Worktrees {
                    st.worktrees
                        .insert(host.clone(), repo_dir.to_string_lossy().into_owned());
                }
                let model_note = worker_model
                    .as_deref()
                    .map(|m| format!(", model={m}"))
                    .unwrap_or_default();
                out.push(format!(
                    "spawned worker {host} (agent={worker_agent}{model_note}) with {stem}"
                ));
            }
        }
        st.branches.entry(r.brief.repo.clone()).or_insert(branch);
        st.sent.insert(stem.clone(), now_iso());
        save_state(ctx, anchor, &st)?;
    }
    Ok(out)
}

// --------------------------------------------------------------------------- say / peek / branch / reopen

fn pane_of(st: &State, who: &str) -> Option<String> {
    if who == MASTER {
        Some(st.master.clone()).filter(|m| !m.is_empty())
    } else {
        st.workers.get(who).cloned()
    }
}

pub fn say(ctx: &Ctx, anchor: &str, who: &str, text: &str) -> Result<Vec<String>> {
    let st = load_state(ctx, anchor)?;
    let Some(p) = pane_of(&st, who) else {
        bail!("no session for {who}");
    };
    Tmux::new(ctx).type_text(&p, text)?;
    Ok(vec![format!("said to {who}")])
}

pub fn peek(ctx: &Ctx, anchor: &str, who: &str, lines: usize) -> Result<String> {
    let st = load_state(ctx, anchor)?;
    let Some(p) = pane_of(&st, who) else {
        bail!("no session {who} in {anchor}");
    };
    let tmux = Tmux::new(ctx);
    if !tmux.alive(&p) {
        bail!("{who} is closed: run `poulpe reopen {anchor}`");
    }
    tmux.capture(&p, lines)
}

pub fn branch(ctx: &Ctx, anchor: &str, repo: &str, name: Option<&str>) -> Result<Vec<String>> {
    let mut st = load_state(ctx, anchor)?;
    if let Some(n) = name {
        st.branches.insert(repo.into(), n.into());
        save_state(ctx, anchor, &st)?;
    }
    let cur = st
        .branches
        .get(repo)
        .cloned()
        .unwrap_or_else(|| "(not set: the first brief names it)".into());
    Ok(vec![format!("{repo}: {cur}")])
}

pub fn reopen(ctx: &Ctx, anchor: &str) -> Result<Vec<String>> {
    let mut st = load_state(ctx, anchor)?;
    let lane_id = if !st.lane.is_empty() && ctx.cfg.lanes.contains_key(&st.lane) {
        st.lane.clone()
    } else {
        ctx.lane_of_anchor(anchor)
    };
    let lane = ctx.lane_cfg(&lane_id)?.clone();
    let tmux = Tmux::new(ctx);
    let mut out = Vec::new();
    if let Some(msg) = docs::pull_on_start(ctx) {
        out.push(msg);
    }

    let mut reopened_any = false;
    if !st.master.is_empty() && !tmux.alive(&st.master) {
        let agent = resolve_agent_id(ctx, Some(&st.agent))?;
        let drv = driver_for(ctx, &agent)?;
        let spec = build_master_spec(ctx, anchor, &lane_id, &lane, &st)?;
        let sid = session_id_of(ctx, anchor, MASTER)
            .or_else(|| drv.find_transcript_session(&ctx.root, &spec.seed_prompt));
        let cmd = drv.build_resume_cmd(ctx, &spec, sid.as_deref())?;
        let said = match &sid {
            Some(id) => format!("resumed {id}"),
            None => "no conversation found: fresh session".into(),
        };
        st.master = open_session(ctx, anchor, MASTER, &ctx.root, &cmd, &agent, false)?;
        out.push(format!("reopened master ({agent}: {said})"));
        reopened_any = true;
    }

    let artifacts_dir = ctx.artifacts_dir(anchor);
    let workers: Vec<String> = st.workers.keys().cloned().collect();
    for who in workers {
        if tmux.alive(&st.workers[&who]) {
            continue;
        }
        let agent = st
            .worker_agents
            .get(&who)
            .cloned()
            .unwrap_or_else(|| st.agent.clone());
        let drv = driver_for(ctx, &agent)?;
        let cwd = if let Some(wt) = st.worktrees.get(&who) {
            PathBuf::from(wt)
        } else if let Some(stage) = crate::engine::plan::stage_session_for(ctx, &lane_id, &who) {
            ctx.find_repo(stage.repo.as_deref().unwrap_or(&who))?
        } else {
            ctx.worker_dir(anchor, &who, st.branches.get(&who).map(String::as_str))?
        };
        let seed_file = ctx.state_dir(anchor).join(format!("{who}.seed.md"));
        let seed_prompt = std::fs::read_to_string(&seed_file).unwrap_or_default();
        let seed_prefix = seed_prompt.lines().next().unwrap_or_default();
        let model = st.worker_models.get(&who).cloned().or_else(|| {
            ctx.cfg
                .resolve_worker_model(&lane_id, &who, st.worker_model.as_deref())
        });
        let spec = LaunchSpec {
            anchor: anchor.into(),
            who: who.clone(),
            is_master: false,
            cwd: cwd.clone(),
            model,
            add_dirs: vec![artifacts_dir.clone()],
            allow_permissions: Vec::new(),
            deny_permissions: Vec::new(),
            mcp_servers: IndexMap::new(),
            seed_file,
            seed_prompt: seed_prompt.clone(),
            status_line_cmd: None,
        };
        let sid = session_id_of(ctx, anchor, &who).or_else(|| {
            if !seed_prefix.is_empty() {
                drv.find_transcript_session(&cwd, seed_prefix)
            } else {
                None
            }
        });
        let cmd = drv.build_resume_cmd(ctx, &spec, sid.as_deref())?;
        let said = match &sid {
            Some(id) => format!("resumed {id}"),
            None => "no conversation found: latest session".into(),
        };
        let pane = open_session(ctx, anchor, &who, &cwd, &cmd, &agent, false)?;
        st.workers.insert(who.clone(), pane);
        out.push(format!("reopened {who} ({agent}: {said})"));
        reopened_any = true;
    }

    save_state(ctx, anchor, &st)?;
    if !reopened_any {
        out.push("all sessions open".into());
    }
    Ok(out)
}

// --------------------------------------------------------------------------- hook / pr-sync / report

pub fn hook(ctx: &Ctx, anchor: &str, who: &str, event: &str, driver_name: Option<&str>, stdin: &str) {
    let live_st = match driver_name.and_then(|d| driver_for(ctx, d).ok()) {
        Some(drv) => drv.parse_hook(event, stdin),
        None => crate::agents::default_parse_hook(event, stdin),
    };
    let _ = write_json(
        &ctx.state_dir(anchor)
            .join("live")
            .join(format!("{who}.json")),
        &live_st,
    );
}

pub fn pr_sync(
    ctx: &Ctx,
    anchor: &str,
    stem: &str,
    pr: Option<&str>,
    out: &mut Vec<String>,
) -> Result<Option<bool>> {
    let briefs = load_briefs(ctx, anchor)?;
    let st = load_state(ctx, anchor)?;
    let rc = receipts(ctx, anchor);
    let Some(b) = briefs.get(stem) else {
        bail!("unknown brief {stem}");
    };
    let paths: Vec<PathBuf> = briefs
        .iter()
        .filter(|(k, ob)| {
            ob.repo == b.repo && (*k == stem || st.sent.contains_key(*k) || rc.contains_key(*k))
        })
        .map(|(_, ob)| ob.path.clone())
        .collect();
    forge::sync_pr_body(ctx, pr, &paths, out)
}

pub fn report(
    ctx: &Ctx,
    anchor: &str,
    stem: &str,
    status: &str,
    pr: Option<&str>,
    note: Option<&str>,
) -> Result<Vec<String>> {
    let lane_id = ctx.lane_of_anchor(anchor);
    let lane = ctx.lane_cfg(&lane_id)?.clone();

    let is_pool_receipt = lane.kind == LaneKind::Staged && stem == lane.pool_receipt_stem;
    let stage_match = lane.post_stages.iter().find(|st| {
        st.kind == PostStageKind::WorkerSession
            && (st.id == stem || st.receipt_stem.as_deref() == Some(stem))
    });
    let is_stage_receipt = stage_match.is_some();

    if is_pool_receipt {
        if status == "done"
            && let Some(gf) = &lane.gate_file
            && !ctx.artifacts_dir(anchor).join(gf).exists()
        {
            bail!(
                "{} is not written yet: write it first, or report blocked",
                ctx.artifacts_dir(anchor).join(gf).display()
            );
        }
    } else if !is_stage_receipt && !load_briefs(ctx, anchor)?.contains_key(stem) {
        bail!("unknown brief or stage receipt `{stem}`");
    }

    let mut out = Vec::new();
    let pr_sync_res = if status == "done" && !is_stage_receipt && !is_pool_receipt {
        pr_sync(ctx, anchor, stem, pr, &mut out)?
    } else {
        None
    };

    let r = Receipt {
        status: status.into(),
        pr: pr.map(Into::into),
        note: note.map(Into::into),
        pr_sync: pr_sync_res,
        at: now_iso(),
    };
    write_json(
        &ctx.state_dir(anchor)
            .join("receipts")
            .join(format!("{stem}.json")),
        &r,
    )?;
    out.push(format!("recorded {stem}: {status}"));

    // Optional tracker forward-only transition on PR opened
    if status == "done"
        && pr.is_some()
        && !is_stage_receipt
        && !is_pool_receipt
        && let Some(at) = &ctx.cfg.tracker.auto_transition
        && let Some(target) = &at.on_pr_opened
    {
        out.extend(tracker::follow_transition(ctx, anchor, target));
    }

    if is_pool_receipt {
        out.push("Stop here: the pool run collects the report for review.".into());
    } else if let Some(stage) = stage_match {
        if status == "done" {
            out.push(stage_done_line(ctx, anchor, &lane, stage));
        }
    } else if Snapshot::load(ctx, anchor).is_ok_and(|s| all_done(&s)) {
        out.push(all_done_line(ctx, anchor, &lane));
    }
    Ok(out)
}

// --------------------------------------------------------------------------- wait & next-stage hints

pub fn all_done(s: &Snapshot) -> bool {
    !s.briefs.is_empty()
        && s.briefs
            .keys()
            .all(|k| s.receipts.get(k).is_some_and(|r| r.status == "done"))
}

pub fn next_stage_after<'a>(
    ctx: &Ctx,
    anchor: &str,
    lane: &'a LaneConfig,
    after_stage_id: Option<&str>,
) -> Option<&'a PostStageConfig> {
    let mut seen = after_stage_id.is_none();
    for st in &lane.post_stages {
        if !seen {
            if Some(st.id.as_str()) == after_stage_id {
                seen = true;
            }
            continue;
        }
        if stage_skipped(ctx, anchor, st) {
            continue;
        }
        return Some(st);
    }
    None
}

pub fn stage_cmd_hint(anchor: &str, st: &PostStageConfig) -> String {
    match st.kind {
        PostStageKind::MergeWait => format!("`poulpe stage {} {anchor} --wait`", st.id),
        PostStageKind::Retro => format!("`poulpe retro {anchor}`"),
        _ => format!("`poulpe stage {} {anchor}`", st.id),
    }
}

pub fn all_done_line(ctx: &Ctx, anchor: &str, lane: &LaneConfig) -> String {
    match next_stage_after(ctx, anchor, lane, None) {
        Some(next) => format!(
            "ALL DONE: every brief has a done receipt. Next stage ({}): {}.",
            next.id,
            stage_cmd_hint(anchor, next)
        ),
        None => format!("ALL DONE: every brief of {anchor} has a done receipt."),
    }
}

pub fn stage_done_line(
    ctx: &Ctx,
    anchor: &str,
    lane: &LaneConfig,
    finished: &PostStageConfig,
) -> String {
    let tag = finished.id.to_uppercase();
    match next_stage_after(ctx, anchor, lane, Some(&finished.id)) {
        Some(next) => format!(
            "{tag} DONE: stage `{}` finished. Next stage ({}): {}.",
            finished.id,
            next.id,
            stage_cmd_hint(anchor, next)
        ),
        None => format!("{tag} DONE: stage `{}` finished (final stage).", finished.id),
    }
}

#[derive(PartialEq, Default, Clone)]
pub struct Watch {
    pub receipts: BTreeMap<String, Receipt>,
    pub attention: IndexMap<String, String>,
    pub all_done: bool,
}

pub fn watch_of(s: &Snapshot, workers: &[WorkerRow]) -> Watch {
    let attention = workers
        .iter()
        .filter(|w| ATTENTION_LABELS.contains(&w.label.as_str()))
        .map(|w| (w.repo.clone(), w.label.clone()))
        .collect();
    Watch {
        receipts: s.receipts.clone(),
        attention,
        all_done: all_done(s),
    }
}

pub fn watch(ctx: &Ctx, anchor: &str) -> Result<Watch> {
    let s = Snapshot::load(ctx, anchor)?;
    let rows = analyse(ctx, &s)?;
    Ok(watch_of(&s, &worker_rows(ctx, &s, &rows, now_ts())))
}

pub fn changes(
    ctx: &Ctx,
    anchor: &str,
    lane: &LaneConfig,
    before: &Watch,
    now: &Watch,
) -> Vec<String> {
    let mut out = Vec::new();
    for (k, v) in &now.receipts {
        if before.receipts.get(k) != Some(v) {
            out.push(format!(
                "RECEIPT {k}: {}  pr={}  {}{}",
                v.status,
                v.pr.as_deref().filter(|p| !p.is_empty()).unwrap_or("-"),
                v.note.as_deref().unwrap_or(""),
                if v.pr_sync == Some(false) {
                    "  PR-SYNC FAILED"
                } else {
                    ""
                }
            ));
            if v.status == "done"
                && let Some(st) = lane.post_stages.iter().find(|s| {
                    s.kind == PostStageKind::WorkerSession
                        && (s.id == *k || s.receipt_stem.as_deref() == Some(k.as_str()))
                })
            {
                out.push(stage_done_line(ctx, anchor, lane, st));
            }
        }
    }
    for (repo, label) in &now.attention {
        if before.attention.get(repo) != Some(label) {
            out.push(format!("ATTENTION {repo}: {label}"));
        }
    }
    if now.all_done && !before.all_done {
        out.push(all_done_line(ctx, anchor, lane));
    }
    out
}

pub fn wait(ctx: &Ctx, anchor: &str, timeout: u64) -> Result<Vec<String>> {
    let lane_id = ctx.lane_of_anchor(anchor);
    let lane = ctx.lane_cfg(&lane_id)?.clone();
    let before = watch(ctx, anchor)?;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(timeout);
    loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        let now = watch(ctx, anchor)?;
        let diff = changes(ctx, anchor, &lane, &before, &now);
        if !diff.is_empty() {
            return Ok(diff);
        }
        if std::time::Instant::now() >= end {
            return Ok(vec!["timeout: no event".into()]);
        }
    }
}
