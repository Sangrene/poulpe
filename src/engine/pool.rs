//! Generic batch pool engine for any `LaneKind::Pool` lane (e.g. bug triage, CVE sweeps).
//!
//! Creates `<runs_dir>/<run>/<manifest_file>`, spawns a pool master session, and drives up to
//! `parallel` concurrent child sessions of `lane.child_lane` in pool mode.

use crate::agents::{LaunchSpec, driver_for, resolve_agent_id};
use crate::config::schema::{LaneConfig, LaneKind};
use crate::config::{resolve_permissions, template};
use crate::engine::actions::{self, MASTER, StartOpts, open_session};
use crate::engine::tmux::Tmux;
use crate::workspace::brief::read_artifact_front_matter;
use crate::workspace::state::{
    Receipt, State, live, load_state, load_state_raw, receipts, save_state, write_json,
};
use crate::workspace::{Ctx, age, now_iso, now_local, now_ts, sh_quote};
use anyhow::{Context, Result, bail};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

pub const INVESTIGATE: &str = "investigate";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PoolRun {
    pub run: String,
    pub lane: String,
    pub created: String,
    pub jql: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub waiting_jql: String,
    pub keys: Vec<String>,
    pub limit: Option<u32>,
    pub parallel: u32,
    pub tickets: Vec<PoolItem>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PoolItem {
    pub key: String,
    pub summary: String,
    #[serde(rename = "type")]
    pub issue_type: String,
    pub status: String,
    pub priority: String,
    pub created: String,
    /// `investigate` (queued) or a sweep verdict (`needs-info`, `duplicate`, `waiting`, `skip`).
    pub sweep: String,
    pub reason: String,
    pub duplicate_of: String,
    pub commented: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub again: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Swept,
    Queued,
    Paused,
    Running,
    Reported(String),
    Earlier,
    Elsewhere,
}

impl Progress {
    pub fn finished(&self) -> bool {
        matches!(self, Progress::Reported(_) | Progress::Earlier)
    }

    pub fn label(&self) -> &str {
        match self {
            Progress::Swept => "swept",
            Progress::Queued => "queued",
            Progress::Paused => "paused",
            Progress::Running => "running",
            Progress::Reported(s) if s == "done" => "reported",
            Progress::Reported(_) => "BLOCKED",
            Progress::Earlier => "earlier",
            Progress::Elsewhere => "busy elsewhere",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ItemView {
    pub item: PoolItem,
    pub progress: Progress,
    pub verdict: String,
    pub fix: String,
    pub confidence: String,
    pub note: String,
    pub attention: String,
    pub pane: String,
    pub alive: bool,
    pub idle: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Counts {
    pub total: usize,
    pub swept: usize,
    pub queued: usize,
    pub running: usize,
    pub reported: usize,
    pub blocked: usize,
}

pub struct PoolStartOpts {
    pub query: Option<String>,
    pub keys: Vec<String>,
    pub limit: Option<u32>,
    pub parallel: Option<u32>,
    pub agent: Option<String>,
    pub master_model: Option<String>,
    pub worker_model: Option<String>,
}

fn pool_lane<'a>(ctx: &'a Ctx, lane_id: &str) -> Result<&'a LaneConfig> {
    let lane = ctx.lane_cfg(lane_id)?;
    if lane.kind != LaneKind::Pool {
        bail!("lane `{lane_id}` is not a pool lane (kind != pool)");
    }
    Ok(lane)
}

pub fn run_dir(ctx: &Ctx, lane: &LaneConfig, run: &str) -> PathBuf {
    ctx.pool_runs_dir(lane).join(run)
}

pub fn manifest_path(ctx: &Ctx, lane: &LaneConfig, run: &str) -> PathBuf {
    run_dir(ctx, lane, run).join(&lane.manifest_file)
}

pub fn load_run(ctx: &Ctx, lane_id: &str, run: &str) -> Result<PoolRun> {
    let lane = pool_lane(ctx, lane_id)?;
    let f = manifest_path(ctx, lane, run);
    let t = std::fs::read_to_string(&f)
        .with_context(|| format!("no pool run `{run}` ({} missing)", f.display()))?;
    serde_json::from_str(&t).with_context(|| format!("parse {}", f.display()))
}

fn next_run_id(ctx: &Ctx, lane: &LaneConfig) -> String {
    let fmt = lane.run_prefix.as_deref().unwrap_or("RUN-%Y%m%d");
    let base = now_local(fmt);
    if !run_dir(ctx, lane, &base).exists() {
        return base;
    }
    for n in 2..100 {
        let cand = format!("{base}-{n}");
        if !run_dir(ctx, lane, &cand).exists() {
            return cand;
        }
    }
    format!("{base}-{}", now_ts())
}

pub fn start(ctx: &Ctx, lane_id: &str, opts: &PoolStartOpts) -> Result<Vec<String>> {
    let lane = pool_lane(ctx, lane_id)?.clone();
    let run_id = next_run_id(ctx, &lane);
    let parallel = opts.parallel.unwrap_or(lane.default_parallel).max(1);
    let (query, waiting_query) = if !opts.keys.is_empty() {
        (String::new(), String::new())
    } else if let Some(q) = &opts.query {
        (q.clone(), String::new())
    } else {
        (
            lane.default_query.clone().unwrap_or_default(),
            lane.waiting_query.clone().unwrap_or_default(),
        )
    };

    let manifest = PoolRun {
        run: run_id.clone(),
        lane: lane_id.into(),
        created: now_iso(),
        jql: query,
        waiting_jql: waiting_query,
        keys: opts.keys.clone(),
        limit: opts.limit,
        parallel,
        tickets: Vec::new(),
    };
    write_json(&manifest_path(ctx, &lane, &run_id), &manifest)?;

    let agent_spec = opts.agent.as_deref().or(lane.agent.as_deref());
    let agent = resolve_agent_id(ctx, agent_spec)?;
    let mut st = State {
        lane: lane_id.into(),
        agent: agent.clone(),
        master_model: opts.master_model.clone(),
        worker_model: opts.worker_model.clone(),
        ..State::default()
    };
    save_state(ctx, &run_id, &st)?;

    let prompt = template::lane_master_prompt(&ctx.root, lane_id, &lane, &run_id, None)?;
    let seed_file = ctx.state_dir(&run_id).join("master.seed.md");
    std::fs::write(&seed_file, &prompt)?;

    let root_s = ctx.root.to_string_lossy().to_string();
    let dir_s = run_dir(ctx, &lane, &run_id).to_string_lossy().to_string();
    let vars = [
        ("anchor", run_id.as_str()),
        ("run", run_id.as_str()),
        ("root", root_s.as_str()),
        ("artifacts_dir", dir_s.as_str()),
    ];
    let (allow, deny) = match lane.permissions_profile.as_deref() {
        Some(p) => resolve_permissions(&ctx.cfg, p, &vars)?,
        None => (Vec::new(), Vec::new()),
    };
    let model = ctx
        .cfg
        .resolve_master_model(lane_id, st.master_model.as_deref());
    let spec = LaunchSpec {
        anchor: run_id.clone(),
        who: MASTER.into(),
        is_master: true,
        cwd: ctx.root.clone(),
        model: model.clone(),
        add_dirs: Vec::new(),
        allow_permissions: allow,
        deny_permissions: deny,
        mcp_servers: IndexMap::new(),
        seed_file,
        seed_prompt: prompt,
        status_line_cmd: Some(format!("{} line {}", ctx.self_cmd(), sh_quote(&run_id))),
    };
    let drv = driver_for(ctx, &agent)?;
    let cmd = drv.build_launch_cmd(ctx, &spec)?;
    st.master = open_session(ctx, &run_id, MASTER, &ctx.root, &cmd, &agent, true)?;
    save_state(ctx, &run_id, &st)?;

    Ok(vec![format!(
        "started pool run {run_id} (lane={lane_id}, agent={agent}, parallel={parallel})"
    )])
}

pub fn view(ctx: &Ctx, lane_id: &str, run: &PoolRun, panes: &HashSet<String>, now: i64) -> Vec<ItemView> {
    let Some(lane) = ctx.cfg.lanes.get(lane_id) else {
        return Vec::new();
    };
    let child_lane_id = lane.child_lane.as_deref().unwrap_or("");
    let child_lane = ctx.cfg.lanes.get(child_lane_id);
    let gate_file = child_lane.and_then(|c| c.gate_file.as_deref());
    let receipt_stem = child_lane
        .map(|c| c.pool_receipt_stem.as_str())
        .unwrap_or("investigation");

    run.tickets
        .iter()
        .map(|t| view_one(ctx, &run.run, t, gate_file, receipt_stem, panes, now))
        .collect()
}

fn view_one(
    ctx: &Ctx,
    run_id: &str,
    t: &PoolItem,
    gate_file: Option<&str>,
    receipt_stem: &str,
    panes: &HashSet<String>,
    now: i64,
) -> ItemView {
    let key = &t.key;
    let fm = gate_file
        .map(|f| read_artifact_front_matter(ctx, key, f))
        .unwrap_or_default();
    let get = |k: &str| fm.get(k).cloned().unwrap_or_default();
    let st = load_state_raw(ctx, key).ok();
    let pane = st.as_ref().map(|s| s.master.clone()).unwrap_or_default();
    let alive = !pane.is_empty() && panes.contains(&pane);
    let session_mine = st.as_ref().is_some_and(|s| s.pool_run == run_id);
    let mine = session_mine || get("triage") == run_id || get("pool_run") == run_id;
    let rc: Option<Receipt> = mine
        .then(|| receipts(ctx, key).remove(receipt_stem))
        .flatten();
    let l = live(ctx, key).remove(MASTER);
    let idle = l.as_ref().is_some_and(|l| l.state == "idle");

    let progress = if t.sweep != INVESTIGATE {
        Progress::Swept
    } else if let Some(r) = &rc {
        Progress::Reported(r.status.clone())
    } else if alive && session_mine {
        Progress::Running
    } else if session_mine {
        Progress::Paused
    } else if t.again {
        Progress::Queued
    } else if !fm.is_empty() {
        Progress::Earlier
    } else if alive {
        Progress::Elsewhere
    } else {
        Progress::Queued
    };

    let stale_secs = ctx.cfg.tmux.stale_seconds;
    let attention = if progress == Progress::Running {
        match &l {
            Some(l) if l.state == "needs_input" => "NEEDS INPUT".into(),
            Some(l) if l.state == "idle" => "IDLE, not reported".into(),
            Some(l) if age(&l.at, now) > stale_secs => "STALE".into(),
            _ => String::new(),
        }
    } else {
        String::new()
    };

    ItemView {
        item: t.clone(),
        progress,
        verdict: get("verdict"),
        fix: get("fix"),
        confidence: get("confidence"),
        note: rc.and_then(|r| r.note).unwrap_or_default(),
        attention,
        pane,
        alive,
        idle,
    }
}

pub fn counts(items: &[ItemView]) -> Counts {
    let mut c = Counts {
        total: items.len(),
        ..Default::default()
    };
    for iv in items {
        match &iv.progress {
            Progress::Swept => c.swept += 1,
            Progress::Queued | Progress::Paused => c.queued += 1,
            Progress::Running => c.running += 1,
            Progress::Reported(s) if s == "done" => c.reported += 1,
            Progress::Earlier => c.reported += 1,
            Progress::Reported(_) => c.blocked += 1,
            Progress::Elsewhere => {}
        }
    }
    c
}

pub fn next(ctx: &Ctx, lane_id: &str, run_id: &str) -> Result<Vec<String>> {
    let lane = pool_lane(ctx, lane_id)?.clone();
    let child_lane_id = lane
        .child_lane
        .clone()
        .context("pool lane missing child_lane")?;
    let child_lane = ctx.lane_cfg(&child_lane_id)?.clone();
    let run = load_run(ctx, lane_id, run_id)?;
    let parent_state = load_state_raw(ctx, run_id).ok();
    let tmux = Tmux::new(ctx);
    let panes = tmux.all_panes();
    let items = view(ctx, lane_id, &run, &panes, now_ts());
    let mut out = Vec::new();

    // Close reported idle child sessions to free slots.
    let mut open_count = 0u32;
    for iv in &items {
        if iv.progress.finished() && iv.alive && iv.idle {
            let _ = tmux.kill(&iv.pane);
            out.push(format!("closed finished session {}", iv.item.key));
        } else if iv.progress == Progress::Running {
            open_count += 1;
        }
    }

    let limit = run.parallel.max(1);
    for iv in &items {
        if open_count >= limit {
            break;
        }
        if !matches!(iv.progress, Progress::Queued | Progress::Paused) {
            continue;
        }
        // If `again: true`, archive earlier receipt before re-running
        if iv.item.again {
            let rc_file = ctx
                .state_dir(&iv.item.key)
                .join("receipts")
                .join(format!("{}.json", child_lane.pool_receipt_stem));
            if rc_file.exists() {
                let archive = ctx
                    .state_dir(&iv.item.key)
                    .join("earlier")
                    .join(format!("{run_id}.json"));
                if let Some(p) = archive.parent() {
                    let _ = std::fs::create_dir_all(p);
                }
                let _ = std::fs::rename(&rc_file, &archive);
            }
        }
        let opts = StartOpts {
            lane: Some(child_lane_id.clone()),
            agent: parent_state
                .as_ref()
                .map(|s| s.agent.clone())
                .filter(|s| !s.is_empty()),
            master_model: parent_state
                .as_ref()
                .and_then(|s| s.worker_model.clone()),
            worker_model: parent_state
                .as_ref()
                .and_then(|s| s.worker_model.clone()),
            hosts: Vec::new(),
            pool_run: Some(run_id.to_string()),
        };
        match actions::start(ctx, &iv.item.key, &opts) {
            Ok(_) => {
                open_count += 1;
                out.push(format!("started {} ({open_count}/{limit})", iv.item.key));
            }
            Err(e) => {
                out.push(format!("FAILED to start {}: {e}", iv.item.key));
            }
        }
    }

    if out.is_empty() {
        out.push(format!(
            "nothing to start ({open_count}/{limit} running)"
        ));
    }
    Ok(out)
}

pub fn status(ctx: &Ctx, lane_id: &str, run_id: &str) -> Result<Vec<String>> {
    let run = load_run(ctx, lane_id, run_id)?;
    let panes = Tmux::new(ctx).all_panes();
    let items = view(ctx, lane_id, &run, &panes, now_ts());
    if items.is_empty() {
        return Ok(vec![format!("{run_id}: no items swept yet")]);
    }
    Ok(items
        .iter()
        .map(|iv| {
            format!(
                "{:<14} {:<12} {:<16} {:<14} {}",
                iv.item.key,
                iv.item.sweep,
                iv.progress.label(),
                iv.verdict,
                iv.fix
            )
            .trim_end()
            .to_string()
        })
        .collect())
}

pub fn retry(ctx: &Ctx, lane_id: &str, run_id: &str, key: &str) -> Result<Vec<String>> {
    let lane = pool_lane(ctx, lane_id)?;
    let child_lane_id = lane
        .child_lane
        .as_deref()
        .context("pool lane missing child_lane")?;
    let child_lane = ctx.lane_cfg(child_lane_id)?;
    let run = load_run(ctx, lane_id, run_id)?;
    if !run.tickets.iter().any(|t| t.key == key) {
        bail!("{key} is not in pool run {run_id}");
    }
    let rc_file = ctx
        .state_dir(key)
        .join("receipts")
        .join(format!("{}.json", child_lane.pool_receipt_stem));
    if rc_file.exists() {
        std::fs::remove_file(&rc_file)?;
    }
    if let Ok(st) = load_state(ctx, key) {
        let tmux = Tmux::new(ctx);
        if tmux.alive(&st.master) {
            let _ = tmux.kill(&st.master);
        }
    }
    Ok(vec![format!(
        "queued {key} again for pool run {run_id}: run `poulpe pool {lane_id} next {run_id}`"
    )])
}

pub fn wait(ctx: &Ctx, lane_id: &str, run_id: &str, timeout: u64) -> Result<Vec<String>> {
    type SnapState = (Vec<ItemView>, BTreeMap<String, (String, String)>);
    let tmux = Tmux::new(ctx);
    let snap = || -> Result<SnapState> {
        let run = load_run(ctx, lane_id, run_id)?;
        let panes = tmux.all_panes();
        let items = view(ctx, lane_id, &run, &panes, now_ts());
        let map = items
            .iter()
            .map(|iv| {
                (
                    iv.item.key.clone(),
                    (iv.progress.label().to_string(), iv.attention.clone()),
                )
            })
            .collect();
        Ok((items, map))
    };

    let (init_items, before) = snap()?;
    let active_total = init_items
        .iter()
        .filter(|iv| iv.item.sweep == INVESTIGATE)
        .count();
    if active_total == 0 {
        return Ok(vec!["NO TICKETS: nothing queued for investigation".into()]);
    }
    if init_items
        .iter()
        .filter(|iv| iv.item.sweep == INVESTIGATE)
        .all(|iv| iv.progress.finished())
    {
        return Ok(vec!["ALL REPORTED".into()]);
    }

    let end = std::time::Instant::now() + std::time::Duration::from_secs(timeout);
    loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        let (now_items, _now_map) = snap()?;
        let mut out = Vec::new();
        for iv in &now_items {
            let prev = before.get(&iv.item.key);
            let cur_lbl = iv.progress.label();
            if prev.map(|p| p.0.as_str()) != Some(cur_lbl) {
                match &iv.progress {
                    Progress::Reported(st) => {
                        out.push(format!("REPORTED {}: {} {}", iv.item.key, st, iv.note));
                    }
                    Progress::Paused => {
                        out.push(format!(
                            "ATTENTION {}: session closed before it reported",
                            iv.item.key
                        ));
                    }
                    _ => {}
                }
            }
            if !iv.attention.is_empty() && prev.map(|p| p.1.as_str()) != Some(&iv.attention) {
                out.push(format!("ATTENTION {}: {}", iv.item.key, iv.attention));
            }
        }
        let all_done = now_items
            .iter()
            .filter(|iv| iv.item.sweep == INVESTIGATE)
            .all(|iv| iv.progress.finished());
        if all_done {
            out.push("ALL REPORTED".into());
        }
        if !out.is_empty() {
            return Ok(out);
        }
        if std::time::Instant::now() >= end {
            return Ok(vec!["timeout: no pool event".into()]);
        }
    }
}

pub fn line(ctx: &Ctx, lane_id: &str, run_id: &str) -> String {
    let Ok(run) = load_run(ctx, lane_id, run_id) else {
        return format!("{run_id} | pool status unavailable");
    };
    let panes = Tmux::new(ctx).all_panes();
    let items = view(ctx, lane_id, &run, &panes, now_ts());
    let c = counts(&items);
    format!(
        "{run_id} | {}/{} reported | {} running | {} queued | {} blocked",
        c.reported,
        c.total.saturating_sub(c.swept),
        c.running,
        c.queued,
        c.blocked
    )
}
