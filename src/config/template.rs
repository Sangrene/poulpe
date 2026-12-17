//! Template interpolation and built-in default prompts.

use crate::config::schema::{Config, LaneConfig, PostStageConfig};
use anyhow::{Context, Result};
use std::path::Path;

pub const DEFAULT_WORKER_RULES: &str = "\
You are a worker session for repo {repo}, started by Poulpe for anchor {anchor}. Briefs arrive one at a time.
Shared contract: {contract}
Rules:
- Implement strictly against the brief and contract. Do not implement work assigned to another repo.
- Follow this repository's own test harness, architecture, and conventions.
- ONE branch and ONE PR per repo for the whole anchor (unless configured otherwise). Never work directly on `{base_branch}`.
- Branches start from an up-to-date `{remote}/{base_branch}` and PRs target `{base_branch}`.
- The first brief creates the branch and PR; every later brief adds commits to that same branch and updates that same PR.
- If a brief or the contract looks wrong, or if the branch/PR is gone, merged, or closed, stop and report blocked instead of working around it.
When a brief is finished (tests green, PR opened or changes ready), report it and stop to wait:
  {poulpe} report {anchor} <STEM> done --pr <url> --note \"<one line>\"
If you cannot continue, report blocked with the reason in --note, then stop and wait.";

pub const DEFAULT_BRIEF_FIRST: &str = "\
{head}
Brief {ticket} (STEM {stem}): {path}
Read it and the contract, then implement it on a NEW branch named {branch}: stop if the working tree is dirty or that branch already exists, otherwise create it from an up-to-date {remote}/{base_branch}. Open its PR into {base_branch}.{stack}
Report with: {poulpe} report {anchor} {stem} done --pr <url> --note \"<one line>\"  (or: blocked)";

pub const DEFAULT_BRIEF_CONTINUE: &str = "\
{head}
Brief {ticket} (STEM {stem}): {path}
Read it and the contract, then implement it as new commits on the existing branch {branch} of this repo: check it out (stop if the working tree is dirty), do NOT create a new branch, and push when done. Reuse the repo's open PR. If that PR or branch is merged, closed, or gone, stop and report blocked.
Report with: {poulpe} report {anchor} {stem} done --pr <url{libnote}> --note \"<one line>\"  (or: blocked)";

pub const DEFAULT_BRIEF_LIBRARY: &str = "\
{head}
Brief {ticket} (STEM {stem}): {path}
This brief changes the shared library {lib}, which has no standalone checkout. Work in this host repo's editable checkout: {libpath} (a separate git repo). Create a NEW branch there named {branch} (stop if it already exists) from an up-to-date {remote}/{base_branch}, implement and test the library change, and push the branch. Report the branch name as --pr.{stack}
Read the brief and the contract first.
Report with: {poulpe} report {anchor} {stem} done --pr <branch-or-url> --note \"<one line>\"  (or: blocked)";

pub const DEFAULT_STAGE_SESSION_PROMPT: &str = "\
You are running post-merge stage `{stage_id}` for anchor {anchor}.
Briefs and contract: {briefs}
Merged PRs:
{prs}
Present your findings and proposals to the human in this session and wait for their explicit decision before finalizing.
When finished, report it and stop to wait:
  {poulpe} report {anchor} {receipt_stem} done --note \"<one-line summary>\"
If blocked, report blocked with the reason in --note, then stop and wait.";

/// Replace each `{key}` occurrence with its value.
pub fn fill(tpl: &str, vars: &[(&str, &str)]) -> String {
    vars.iter().fold(tpl.to_string(), |s, (k, v)| {
        s.replace(&format!("{{{k}}}"), v)
    })
}

/// Load a prompt from inline text, or from a file relative to `root`, else fall back to `default`.
pub fn load_prompt(
    root: &Path,
    inline: Option<&str>,
    file: Option<&str>,
    default: &str,
) -> Result<String> {
    if let Some(s) = inline.filter(|s| !s.is_empty()) {
        return Ok(s.to_string());
    }
    if let Some(f) = file.filter(|f| !f.is_empty()) {
        let p = if Path::new(f).is_absolute() {
            Path::new(f).to_path_buf()
        } else {
            root.join(f)
        };
        return std::fs::read_to_string(&p)
            .with_context(|| format!("read prompt template {}", p.display()));
    }
    Ok(default.to_string())
}

pub fn worker_rules_tpl(root: &Path, cfg: &Config) -> Result<String> {
    load_prompt(
        root,
        cfg.prompts.worker_rules.as_deref(),
        cfg.prompts.worker_rules_file.as_deref(),
        DEFAULT_WORKER_RULES,
    )
}

pub fn brief_first_tpl(root: &Path, cfg: &Config) -> Result<String> {
    load_prompt(
        root,
        cfg.prompts.brief_first.as_deref(),
        cfg.prompts.brief_first_file.as_deref(),
        DEFAULT_BRIEF_FIRST,
    )
}

pub fn brief_continue_tpl(root: &Path, cfg: &Config) -> Result<String> {
    load_prompt(
        root,
        cfg.prompts.brief_continue.as_deref(),
        cfg.prompts.brief_continue_file.as_deref(),
        DEFAULT_BRIEF_CONTINUE,
    )
}

pub fn brief_library_tpl(root: &Path, cfg: &Config) -> Result<String> {
    load_prompt(
        root,
        cfg.prompts.brief_library.as_deref(),
        cfg.prompts.brief_library_file.as_deref(),
        DEFAULT_BRIEF_LIBRARY,
    )
}

pub fn lane_master_prompt(
    root: &Path,
    lane_id: &str,
    lane: &LaneConfig,
    anchor: &str,
    pool_run: Option<&str>,
) -> Result<String> {
    let default = if let Some(run) = pool_run {
        format!(
            "Invoke the poulpe-{lane_id} skill for {anchor} in pool mode for run {run} and follow it."
        )
    } else {
        format!("Invoke the poulpe-orchestrate skill for anchor {anchor} (lane {lane_id}) and follow it.")
    };
    let tpl = if pool_run.is_some() {
        load_prompt(
            root,
            lane.pool_mode_prompt.as_deref(),
            lane.pool_mode_prompt_file.as_deref(),
            &default,
        )?
    } else {
        load_prompt(
            root,
            lane.master_prompt.as_deref(),
            lane.master_prompt_file.as_deref(),
            &default,
        )?
    };
    let run_s = pool_run.unwrap_or("");
    Ok(fill(
        &tpl,
        &[("anchor", anchor), ("run", run_s), ("lane", lane_id)],
    ))
}

pub fn stage_session_prompt(root: &Path, stage: &PostStageConfig) -> Result<String> {
    load_prompt(
        root,
        stage.prompt.as_deref(),
        stage.prompt_file.as_deref(),
        DEFAULT_STAGE_SESSION_PROMPT,
    )
}
