//! Issue tracker integration (`jira`, `github_issues`, `linear`, `command`, `none`)
//! with configurable status flow and opt-in forward-only auto-transitions.

use crate::config::schema::TrackerType;
use crate::config::template;
use crate::workspace::Ctx;
use crate::workspace::brief::read_artifact_front_matter;
use serde_json::Value;
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct IssueInfo {
    pub status: String,
    /// `new`, `indeterminate`, or `done`.
    pub category: String,
    pub summary: String,
    pub assignee: String,
    pub issue_type: String,
}

pub fn enabled(ctx: &Ctx) -> bool {
    ctx.cfg.tracker.kind != TrackerType::None
}

/// Rank of a status in `tracker.status_flow` (case-insensitive).
pub fn status_rank(ctx: &Ctx, status: &str) -> Option<usize> {
    ctx.cfg
        .tracker
        .status_flow
        .iter()
        .position(|s| s.eq_ignore_ascii_case(status))
}

/// True when `status` is strictly behind `target` in `tracker.status_flow`.
pub fn status_behind(ctx: &Ctx, status: &str, target: &str) -> bool {
    matches!(
        (status_rank(ctx, status), status_rank(ctx, target)),
        (Some(a), Some(b)) if a < b
    )
}

/// Fetch issue details for `keys` from the configured tracker.
pub fn fetch_issues(ctx: &Ctx, keys: &[String]) -> Result<HashMap<String, IssueInfo>, String> {
    if keys.is_empty() || !enabled(ctx) {
        return Ok(HashMap::new());
    }
    match ctx.cfg.tracker.kind {
        TrackerType::None => Ok(HashMap::new()),
        TrackerType::Jira => fetch_jira(ctx, keys),
        TrackerType::GithubIssues => fetch_github_issues(ctx, keys),
        TrackerType::Linear => fetch_linear(ctx, keys),
        TrackerType::Command => fetch_command(ctx, keys),
    }
}

/// Current authenticated tracker user display name.
pub fn me(ctx: &Ctx) -> Option<String> {
    match ctx.cfg.tracker.kind {
        TrackerType::None => None,
        TrackerType::Jira => jira_me(ctx),
        TrackerType::GithubIssues => Command::new("gh")
            .args(["api", "user", "--jq", ".login"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty()),
        TrackerType::Linear => linear_me(ctx),
        TrackerType::Command => {
            let cmd = &ctx.cfg.tracker.me_cmd;
            if cmd.is_empty() {
                return None;
            }
            Command::new(&cmd[0])
                .args(&cmd[1..])
                .current_dir(&ctx.root)
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty())
        }
    }
}

fn jira_creds(ctx: &Ctx) -> Result<(String, String), String> {
    let t = &ctx.cfg.tracker;
    let base = t
        .base_url
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| ctx.read_secret(&t.base_url_env, t.env_file.as_deref()))
        .ok_or_else(|| format!("missing {} (or tracker.base_url)", t.base_url_env))?;
    let token = ctx
        .read_secret(&t.token_env, t.env_file.as_deref())
        .ok_or_else(|| format!("missing {}", t.token_env))?;
    Ok((base.trim_end_matches('/').to_string(), token))
}

fn jira_me(ctx: &Ctx) -> Option<String> {
    let (base, token) = jira_creds(ctx).ok()?;
    let url = format!("{base}/rest/api/2/myself");
    let mut resp = ureq::get(&url)
        .header("Authorization", &format!("Bearer {token}"))
        .call()
        .ok()?;
    let v: Value = resp.body_mut().read_json().ok()?;
    v.get("displayName")
        .or_else(|| v.get("name"))
        .and_then(Value::as_str)
        .map(String::from)
}

fn fetch_jira(ctx: &Ctx, keys: &[String]) -> Result<HashMap<String, IssueInfo>, String> {
    let (base, token) = jira_creds(ctx)?;
    let mut out = HashMap::new();
    for chunk in keys.chunks(50) {
        let jql = format!("key in ({})", chunk.join(","));
        let url = format!("{base}/rest/api/2/search");
        let body = serde_json::json!({
            "jql": jql,
            "maxResults": chunk.len(),
            "fields": ["summary", "status", "assignee", "issuetype"]
        });
        let mut resp = ureq::post(&url)
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(&body)
            .map_err(|e| e.to_string())?;
        let v: Value = resp.body_mut().read_json().map_err(|e| e.to_string())?;
        if let Some(issues) = v.get("issues").and_then(Value::as_array) {
            for iss in issues {
                let Some(key) = iss.get("key").and_then(Value::as_str) else {
                    continue;
                };
                out.insert(
                    key.to_string(),
                    IssueInfo {
                        status: iss
                            .pointer("/fields/status/name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .into(),
                        category: iss
                            .pointer("/fields/status/statusCategory/key")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .into(),
                        summary: iss
                            .pointer("/fields/summary")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .into(),
                        assignee: iss
                            .pointer("/fields/assignee/displayName")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .into(),
                        issue_type: iss
                            .pointer("/fields/issuetype/name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .into(),
                    },
                );
            }
        }
    }
    Ok(out)
}

fn fetch_github_issues(ctx: &Ctx, keys: &[String]) -> Result<HashMap<String, IssueInfo>, String> {
    let mut out = HashMap::new();
    for key in keys {
        let num = key.trim_start_matches('#');
        let o = Command::new("gh")
            .args([
                "issue",
                "view",
                num,
                "--json",
                "title,state,assignees,labels",
            ])
            .current_dir(&ctx.root)
            .output()
            .map_err(|e| e.to_string())?;
        if !o.status.success() {
            continue;
        }
        if let Ok(v) = serde_json::from_slice::<Value>(&o.stdout) {
            let state = v.get("state").and_then(Value::as_str).unwrap_or("OPEN");
            let category = if state.eq_ignore_ascii_case("CLOSED") {
                "done"
            } else {
                "indeterminate"
            };
            let assignee = v
                .pointer("/assignees/0/login")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let issue_type = v
                .get("labels")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(|l| l.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("Issue")
                .to_string();
            out.insert(
                key.clone(),
                IssueInfo {
                    status: state.into(),
                    category: category.into(),
                    summary: v.get("title").and_then(Value::as_str).unwrap_or("").into(),
                    assignee,
                    issue_type,
                },
            );
        }
    }
    Ok(out)
}

fn linear_me(ctx: &Ctx) -> Option<String> {
    let token = ctx.read_secret(&ctx.cfg.tracker.token_env, ctx.cfg.tracker.env_file.as_deref())?;
    let mut resp = ureq::post("https://api.linear.app/graphql")
        .header("Authorization", &token)
        .send_json(&serde_json::json!({"query": "{ viewer { name } }"}))
        .ok()?;
    let v: Value = resp.body_mut().read_json().ok()?;
    v.pointer("/data/viewer/name")
        .and_then(Value::as_str)
        .map(String::from)
}

fn fetch_linear(ctx: &Ctx, keys: &[String]) -> Result<HashMap<String, IssueInfo>, String> {
    let token = ctx
        .read_secret(&ctx.cfg.tracker.token_env, ctx.cfg.tracker.env_file.as_deref())
        .ok_or_else(|| format!("missing {}", ctx.cfg.tracker.token_env))?;
    let mut out = HashMap::new();
    for key in keys {
        let query = r#"query($id: String!) { issue(id: $id) { identifier title state { name type } assignee { name } labels { nodes { name } } } }"#;
        let body = serde_json::json!({"query": query, "variables": {"id": key}});
        let Ok(mut resp) = ureq::post("https://api.linear.app/graphql")
            .header("Authorization", &token)
            .send_json(&body)
        else {
            continue;
        };
        let Ok(v) = resp.body_mut().read_json::<Value>() else {
            continue;
        };
        if let Some(iss) = v.pointer("/data/issue")
            && !iss.is_null()
        {
            let st_type = iss
                .pointer("/state/type")
                .and_then(Value::as_str)
                .unwrap_or("");
            let category = match st_type {
                "completed" | "canceled" => "done",
                "started" => "indeterminate",
                _ => "new",
            };
            out.insert(
                key.clone(),
                IssueInfo {
                    status: iss
                        .pointer("/state/name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .into(),
                    category: category.into(),
                    summary: iss.get("title").and_then(Value::as_str).unwrap_or("").into(),
                    assignee: iss
                        .pointer("/assignee/name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .into(),
                    issue_type: iss
                        .pointer("/labels/nodes/0/name")
                        .and_then(Value::as_str)
                        .unwrap_or("Issue")
                        .into(),
                },
            );
        }
    }
    Ok(out)
}

fn fetch_command(ctx: &Ctx, keys: &[String]) -> Result<HashMap<String, IssueInfo>, String> {
    let cmd = &ctx.cfg.tracker.fetch_cmd;
    if cmd.is_empty() {
        return Err("tracker.fetch_cmd is not configured".into());
    }
    let joined = keys.join(",");
    let rendered: Vec<String> = cmd
        .iter()
        .map(|a| template::fill(a, &[("keys", &joined)]))
        .collect();
    let o = Command::new(&rendered[0])
        .args(&rendered[1..])
        .current_dir(&ctx.root)
        .output()
        .map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    let v: Value = serde_json::from_slice(&o.stdout).map_err(|e| e.to_string())?;
    let mut out = HashMap::new();
    if let Some(map) = v.as_object() {
        for (k, val) in map {
            out.insert(
                k.clone(),
                IssueInfo {
                    status: val.get("status").and_then(Value::as_str).unwrap_or("").into(),
                    category: val
                        .get("category")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .into(),
                    summary: val
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .into(),
                    assignee: val
                        .get("assignee")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .into(),
                    issue_type: val
                        .get("issue_type")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .into(),
                },
            );
        }
    }
    Ok(out)
}

// --------------------------------------------------------------------------- forward-only auto-transition

pub fn is_auto_transition_opted_in(ctx: &Ctx, anchor: &str) -> bool {
    let Some(at) = &ctx.cfg.tracker.auto_transition else {
        return false;
    };
    if at.opt_in_file.is_empty() || at.opt_in_key.is_empty() {
        return true;
    }
    let fm = read_artifact_front_matter(ctx, anchor, &at.opt_in_file);
    fm.get(&at.opt_in_key)
        .is_some_and(|v| v.eq_ignore_ascii_case(&at.opt_in_value))
}

/// Forward-only tracker auto-transition when `opt_in` holds and status is behind `target`.
pub fn follow_transition(ctx: &Ctx, anchor: &str, target: &str) -> Option<String> {
    let at = ctx.cfg.tracker.auto_transition.as_ref()?;
    if !enabled(ctx) || !is_auto_transition_opted_in(ctx, anchor) {
        return None;
    }
    let say = |m: String| Some(format!("Tracker (for the human): {m}"));
    let status = match fetch_issues(ctx, &[anchor.to_string()]) {
        Ok(m) => match m.get(anchor) {
            Some(i) => i.status.clone(),
            None => return say(format!("{anchor} not found: move it to {target} manually")),
        },
        Err(e) => {
            return say(format!(
                "could not read {anchor} ({e}): move it to {target} manually"
            ));
        }
    };
    if !ctx.cfg.tracker.status_flow.is_empty() {
        if status_rank(ctx, &status).is_none() {
            return say(format!(
                "{anchor} is {status}, outside configured status_flow: not moved to {target}"
            ));
        }
        if !at.min_status.is_empty() && status_behind(ctx, &status, &at.min_status) {
            return say(format!(
                "{anchor} is still {status} (behind {}): not moved to {target}",
                at.min_status
            ));
        }
        if !status_behind(ctx, &status, target) {
            return None;
        }
    }
    if at.command.is_empty() {
        return say(format!(
            "no auto_transition.command configured: move {anchor} to {target} manually"
        ));
    }
    let timeout = if at.timeout_seconds == 0 {
        30
    } else {
        at.timeout_seconds
    };
    let rendered: Vec<String> = at
        .command
        .iter()
        .map(|a| template::fill(a, &[("key", anchor), ("target", target)]))
        .collect();
    say(match run_transition_cmd(&ctx.root, &rendered, timeout) {
        Ok(line) => line,
        Err(e) => format!("could not move {anchor} to {target}: {e}"),
    })
}

fn run_transition_cmd(
    cwd: &std::path::Path,
    cmd: &[String],
    timeout_secs: u64,
) -> Result<String, String> {
    let mut child = Command::new(&cmd[0])
        .args(&cmd[1..])
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let end = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(_) => break,
            None if Instant::now() >= end => {
                let _ = child.kill();
                return Err(format!("timed out after {timeout_secs}s"));
            }
            None => std::thread::sleep(Duration::from_millis(200)),
        }
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let last = |b: &[u8]| {
        String::from_utf8_lossy(b)
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    if out.status.success() {
        Ok(last(&out.stdout))
    } else {
        Err(last(&out.stderr))
    }
}
