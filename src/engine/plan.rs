//! DAG brief readiness analysis, hosted-library resolution, worker/stage status rows, and status line.

use crate::agents::{driver_for, heuristic_pane_state};
use crate::config::schema::{PostStageConfig, PostStageKind};
use crate::engine::tmux::Tmux;
use crate::workspace::brief::{Brief, load_briefs};
use crate::workspace::state::{Live, Receipt, State, live, load_state, receipts};
use crate::workspace::{Ctx, age, fmt_age};
use anyhow::{Result, bail};
use indexmap::IndexMap;
use std::collections::BTreeMap;

pub const ATTENTION_LABELS: [&str; 5] = [
    "NEEDS INPUT",
    "IDLE, brief not reported",
    "IDLE, waiting for the human",
    "STALE",
    "BLOCKED",
];

pub struct Snapshot {
    pub lane_id: String,
    pub briefs: IndexMap<String, Brief>,
    pub state: State,
    pub receipts: BTreeMap<String, Receipt>,
    pub live: BTreeMap<String, Live>,
}

impl Snapshot {
    pub fn load(ctx: &Ctx, anchor: &str) -> Result<Snapshot> {
        let state = load_state(ctx, anchor)?;
        let lane_id = if !state.lane.is_empty() && ctx.cfg.lanes.contains_key(&state.lane) {
            state.lane.clone()
        } else {
            ctx.lane_of_anchor(anchor)
        };
        Ok(Snapshot {
            lane_id,
            briefs: load_briefs(ctx, anchor)?,
            state,
            receipts: receipts(ctx, anchor),
            live: live(ctx, anchor),
        })
    }

    pub fn brief_state(&self, stem: &str) -> &str {
        match self.receipts.get(stem) {
            Some(r) => &r.status,
            None if self.state.sent.contains_key(stem) => "sent",
            None => "pending",
        }
    }
}

/// Map brief stem -> executing repo. Hosted library briefs run inside their configured host service,
/// or the first (by stem) non-library brief waiting on them.
pub fn resolve_exec(
    ctx: &Ctx,
    briefs: &IndexMap<String, Brief>,
    hosts: &IndexMap<String, String>,
) -> Result<IndexMap<String, String>> {
    let mut out = IndexMap::new();
    for (stem, b) in briefs {
        if !ctx.cfg.is_hosted_library(&b.repo) {
            out.insert(stem.clone(), b.repo.clone());
            continue;
        }
        let lib = if ctx.cfg.workspace.repo_name_normalization {
            b.repo.replace('-', "_")
        } else {
            b.repo.clone()
        };
        let host = match hosts.get(&lib).or_else(|| hosts.get(&b.repo)) {
            Some(h) => h.clone(),
            None => {
                let mut users: Vec<&String> = briefs
                    .iter()
                    .filter(|(_, ob)| {
                        ob.after.contains(stem) && !ctx.cfg.is_hosted_library(&ob.repo)
                    })
                    .map(|(o, _)| o)
                    .collect();
                users.sort();
                match users.first() {
                    Some(u) => briefs[*u].repo.clone(),
                    None => bail!(
                        "{stem}: no service brief waits on hosted library {lib}; pass --host {lib}=<service> to start"
                    ),
                }
            }
        };
        out.insert(stem.clone(), host);
    }
    Ok(out)
}

#[derive(Clone, Debug)]
pub struct Row {
    pub brief: Brief,
    pub exec: String,
    pub lib: bool,
    pub state: String,
    pub unmet: Vec<String>,
    pub busy: bool,
    pub ready: bool,
}

impl Row {
    pub fn why(&self) -> String {
        if self.ready {
            "READY".into()
        } else if !self.unmet.is_empty() {
            format!("waits on {}", self.unmet.join(", "))
        } else if self.busy && self.state == "pending" {
            "repo busy".into()
        } else {
            String::new()
        }
    }
}

pub fn analyse(ctx: &Ctx, s: &Snapshot) -> Result<Vec<Row>> {
    let execs = resolve_exec(ctx, &s.briefs, &s.state.hosts)?;
    let mut rows = Vec::new();
    for (stem, b) in &s.briefs {
        let state = s.brief_state(stem).to_string();
        let unmet: Vec<String> = b
            .after
            .iter()
            .filter(|a| {
                (if s.briefs.contains_key(*a) {
                    s.brief_state(a)
                } else {
                    "external"
                }) != "done"
            })
            .cloned()
            .collect();
        let busy = s.briefs.keys().any(|o| {
            o != stem && execs[o] == execs[stem] && matches!(s.brief_state(o), "sent" | "blocked")
        });
        let ready = state == "pending" && unmet.is_empty() && !busy;
        rows.push(Row {
            brief: b.clone(),
            exec: execs[stem].clone(),
            lib: ctx.cfg.is_hosted_library(&b.repo),
            state,
            unmet,
            busy,
            ready,
        });
    }
    Ok(rows)
}

#[derive(Clone, Debug)]
pub struct WorkerRow {
    pub repo: String,
    pub agent: String,
    pub model: String,
    pub done: usize,
    pub total: usize,
    pub label: String,
    pub since: String,
    pub brief: String,
    pub note: String,
}

/// Find a `worker_session` post-stage config matching worker key `who`.
pub fn stage_session_for<'a>(ctx: &'a Ctx, lane_id: &str, who: &str) -> Option<&'a PostStageConfig> {
    ctx.cfg.lanes.get(lane_id)?.post_stages.iter().find(|st| {
        st.kind == PostStageKind::WorkerSession
            && (st.id == who || st.receipt_stem.as_deref() == Some(who))
    })
}

pub fn worker_rows(ctx: &Ctx, s: &Snapshot, rows: &[Row], now: i64) -> Vec<WorkerRow> {
    let stale_secs = ctx.cfg.tmux.stale_seconds;
    let tmux = Tmux::new(ctx);
    let mut out = Vec::new();

    for (who, pane) in &s.state.workers {
        let agent = s
            .state
            .worker_agents
            .get(who)
            .cloned()
            .unwrap_or_else(|| s.state.agent.clone());
        let model = s
            .state
            .worker_models
            .get(who)
            .cloned()
            .unwrap_or_default();
        let native_hooks = driver_for(ctx, &agent)
            .map(|d| d.supports_native_hooks())
            .unwrap_or(false);

        if let Some(stage) = stage_session_for(ctx, &s.lane_id, who) {
            out.push(stage_worker_row(
                ctx,
                s,
                stage,
                who,
                pane,
                &agent,
                &model,
                native_hooks,
                stale_secs,
                now,
                &tmux,
            ));
            continue;
        }

        let mine: Vec<&Row> = rows.iter().filter(|r| &r.exec == who).collect();
        let finished = mine.iter().filter(|r| r.state == "done").count();
        let blocked = mine.iter().any(|r| r.state == "blocked");
        let active: Vec<&&Row> = mine.iter().filter(|r| r.state == "sent").collect();
        let l = s.live.get(who);
        let secs = l.map(|l| age(&l.at, now)).unwrap_or(0);

        let mut note = l.map(|l| l.detail.clone()).unwrap_or_default();
        let label = if blocked {
            "BLOCKED".to_string()
        } else if active.is_empty() {
            if finished == mine.len() {
                "done".to_string()
            } else {
                "idle (next brief not ready)".to_string()
            }
        } else if !native_hooks {
            // Heuristic check for agents without native hooks (e.g. codex, copilot, custom)
            if let Some(l) = l
                && l.state == "idle"
            {
                "IDLE, brief not reported".to_string()
            } else if let Ok(text) = tmux.capture(pane, 20)
                && let Ok(drv) = driver_for(ctx, &agent)
                && let Some(("needs_input", msg)) =
                    heuristic_pane_state(&text, &drv.input_prompt_patterns(ctx))
            {
                note = msg;
                "NEEDS INPUT".to_string()
            } else {
                "running".to_string()
            }
        } else {
            match l {
                None => "starting".to_string(),
                Some(l) if l.state == "needs_input" => "NEEDS INPUT".to_string(),
                Some(l) if l.state == "idle" => "IDLE, brief not reported".to_string(),
                Some(_) if secs > stale_secs => "STALE".to_string(),
                Some(_) => "working".to_string(),
            }
        };

        out.push(WorkerRow {
            repo: who.clone(),
            agent,
            model,
            done: finished,
            total: mine.len(),
            label,
            since: if l.is_some() && !active.is_empty() {
                fmt_age(secs)
            } else {
                String::new()
            },
            brief: active
                .first()
                .map(|r| r.brief.stem.clone())
                .unwrap_or_default(),
            note,
        });
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn stage_worker_row(
    ctx: &Ctx,
    s: &Snapshot,
    stage: &PostStageConfig,
    who: &str,
    pane: &str,
    agent: &str,
    model: &str,
    native_hooks: bool,
    stale_secs: i64,
    now: i64,
    tmux: &Tmux,
) -> WorkerRow {
    let stem = stage.receipt_stem.as_deref().unwrap_or(&stage.id);
    let rc = s.receipts.get(stem);
    let l = s.live.get(who);
    let secs = l.map(|l| age(&l.at, now)).unwrap_or(0);
    let open = rc.is_none();
    let idle_label = stage
        .idle_label
        .as_deref()
        .unwrap_or("IDLE, waiting for the human");
    let mut note = l.map(|l| l.detail.clone()).unwrap_or_default();

    let label = match (rc.map(|r| r.status.as_str()), l) {
        (Some("done"), _) => "done".to_string(),
        (Some(_), _) => "BLOCKED".to_string(),
        (None, _) if !native_hooks => {
            if let Ok(text) = tmux.capture(pane, 20)
                && let Ok(drv) = driver_for(ctx, agent)
                && let Some(("needs_input", msg)) =
                    heuristic_pane_state(&text, &drv.input_prompt_patterns(ctx))
            {
                note = msg;
                "NEEDS INPUT".to_string()
            } else if l.is_some_and(|l| l.state == "idle") {
                idle_label.to_string()
            } else {
                "running".to_string()
            }
        }
        (None, None) => "starting".to_string(),
        (None, Some(l)) if l.state == "needs_input" => "NEEDS INPUT".to_string(),
        (None, Some(l)) if l.state == "idle" => idle_label.to_string(),
        (None, Some(_)) if secs > stale_secs => "STALE".to_string(),
        (None, Some(_)) => "working".to_string(),
    };

    WorkerRow {
        repo: who.to_string(),
        agent: agent.to_string(),
        model: model.to_string(),
        done: usize::from(rc.is_some_and(|r| r.status == "done")),
        total: 1,
        label,
        since: if l.is_some() && open {
            fmt_age(secs)
        } else {
            String::new()
        },
        brief: if open {
            stage.id.clone()
        } else {
            String::new()
        },
        note,
    }
}

pub fn plan_lines(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .map(|r| {
            let place = if r.lib {
                format!("[{} -> in {}] ", r.brief.repo, r.exec)
            } else {
                String::new()
            };
            format!("{:<8} {:<46} {}{}", r.state, r.brief.stem, place, r.why())
        })
        .collect()
}

pub fn status_lines(ws: &[WorkerRow]) -> Vec<String> {
    if ws.is_empty() {
        return vec!["no workers yet".into()];
    }
    ws.iter()
        .map(|w| {
            let since = if !w.since.is_empty() && w.label != "working" {
                format!(" {}", w.since)
            } else {
                String::new()
            };
            let meta = if !w.model.is_empty() {
                format!("[{}:{}]", w.agent, w.model)
            } else {
                format!("[{}]", w.agent)
            };
            format!(
                "{:<24} {:<24} {}/{}  {}{}  {}",
                w.repo, meta, w.done, w.total, w.label, since, w.brief
            )
            .trim_end()
            .to_string()
        })
        .collect()
}

pub fn status_line(anchor: &str, ws: &[WorkerRow]) -> String {
    if ws.is_empty() {
        return format!("{anchor} | no workers yet");
    }
    let short = |w: &WorkerRow| {
        format!(
            "{} {}/{} {}",
            w.repo.strip_suffix("-service").unwrap_or(&w.repo),
            w.done,
            w.total,
            w.label.to_lowercase()
        )
    };
    format!(
        "{anchor} | {}",
        ws.iter().map(short).collect::<Vec<_>>().join(" | ")
    )
}
