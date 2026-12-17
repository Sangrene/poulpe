//! Plain-file runtime state in `<state_dir>/<ANCHOR>/`: `state.json`, `receipts/<stem>.json`, `live/<who>.json`.

use crate::config::schema::PostStageConfig;
use crate::workspace::Ctx;
use crate::workspace::brief::matches_condition;
use anyhow::{Context, Result, anyhow};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Lane ID this anchor runs in (e.g. `feature`, `bug`, `triage`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lane: String,
    /// Resolved agent for the orchestrating master (`claude`, `antigravity`, `codex`, `copilot`, ...).
    #[serde(default)]
    pub agent: String,
    /// Optional explicit model override for the master session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_model: Option<String>,
    /// Optional explicit default model override for implementation workers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_model: Option<String>,
    /// tmux pane id of the master session (`%12`).
    #[serde(default)]
    pub master: String,
    /// Pool run ID when this anchor was spawned as a child of a pool lane.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pool_run: String,
    /// worker/stage name -> tmux pane id, in spawn order.
    #[serde(default)]
    pub workers: IndexMap<String, String>,
    /// worker/stage name -> resolved agent id (supports mixed agents per repo!).
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub worker_agents: IndexMap<String, String>,
    /// worker/stage name -> resolved model name (for visibility & reopen).
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub worker_models: IndexMap<String, String>,
    /// brief stem -> ISO timestamp it was sent.
    #[serde(default)]
    pub sent: IndexMap<String, String>,
    /// hosted library -> host service repo.
    #[serde(default)]
    pub hosts: IndexMap<String, String>,
    /// repo -> the ONE branch of that repo for the whole anchor.
    #[serde(default)]
    pub branches: IndexMap<String, String>,
    /// repo -> worktree path (when topology == worktrees).
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub worktrees: IndexMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub status: String,
    #[serde(default)]
    pub pr: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub pr_sync: Option<bool>,
    #[serde(default)]
    pub at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Live {
    pub state: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub event: String,
    pub at: String,
    /// Agent conversation / session ID recorded by hooks, so `reopen` resumes the exact session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

pub fn has_state(ctx: &Ctx, anchor: &str) -> bool {
    ctx.state_dir(anchor).join("state.json").exists()
}

/// Read `state.json` without tmux pane liveness filtering (used during lane detection).
pub fn load_state_raw(ctx: &Ctx, anchor: &str) -> Result<State> {
    let f = ctx.state_dir(anchor).join("state.json");
    if !f.exists() {
        return Err(anyhow!(
            "no state for {anchor}: start it with `poulpe start {anchor}`"
        ));
    }
    serde_json::from_str(&std::fs::read_to_string(&f)?)
        .with_context(|| format!("parse {}", f.display()))
}

/// Load `state.json` and mark any recycled tmux pane IDs belonging to another anchor as stale.
pub fn load_state(ctx: &Ctx, anchor: &str) -> Result<State> {
    let mut st = load_state_raw(ctx, anchor)?;
    let tmux = crate::engine::tmux::Tmux::new(ctx);
    for pane in std::iter::once(&mut st.master).chain(st.workers.values_mut()) {
        if pane.starts_with('%') && !tmux.belongs_to(pane, anchor) {
            *pane = format!("stale:{pane}");
        }
    }
    Ok(st)
}

pub fn save_state(ctx: &Ctx, anchor: &str, st: &State) -> Result<()> {
    write_json(&ctx.state_dir(anchor).join("state.json"), st)
}

pub fn pool_run_of(ctx: &Ctx, anchor: &str) -> Option<String> {
    load_state_raw(ctx, anchor)
        .ok()
        .map(|s| s.pool_run)
        .filter(|t| !t.is_empty())
}

pub fn stage_skipped(ctx: &Ctx, anchor: &str, stage: &PostStageConfig) -> bool {
    stage
        .skip_if
        .as_ref()
        .is_some_and(|cond| matches_condition(ctx, anchor, cond))
}

fn read_dir<T: DeserializeOwned>(d: &Path) -> BTreeMap<String, T> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "json")
            && let Some(v) = std::fs::read_to_string(&p)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
        {
            out.insert(
                p.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                v,
            );
        }
    }
    out
}

pub fn receipts(ctx: &Ctx, anchor: &str) -> BTreeMap<String, Receipt> {
    read_dir(&ctx.state_dir(anchor).join("receipts"))
}

pub fn live(ctx: &Ctx, anchor: &str) -> BTreeMap<String, Live> {
    read_dir(&ctx.state_dir(anchor).join("live"))
}

/// Atomic JSON write (temp file + rename).
pub fn write_json<T: Serialize>(path: &Path, data: &T) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(data)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}
