//! Git forge integration (`github`, `gitlab`, `command`, `none`), local git inspection, and `pr-sync`.

use crate::config::schema::ForgeType;
use crate::config::template;
use crate::workspace::Ctx;
use anyhow::{Context, Result, bail};
use regex::Regex;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

static PR_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^https?://\S+/(pull|merge_requests)/\d+").unwrap());

pub fn is_pr_url(s: &str) -> bool {
    PR_URL.is_match(s)
}

#[derive(Clone, Debug, Default)]
pub struct RepoInfo {
    pub current: String,
    pub dirty: usize,
    pub branch_exists: bool,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    pub base: String,
    pub commits: Vec<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct PrInfo {
    pub url: String,
    pub title: String,
    pub state: String,
    pub draft: bool,
    pub review: String,
    pub checks: String,
    pub failing: Vec<String>,
    pub author: String,
    pub merge_commit: String,
    pub briefs: Vec<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PrState {
    pub repo: String,
    pub url: Option<String>,
    /// OPEN | MERGED | CLOSED | NONE | ERROR
    pub state: String,
    pub detail: String,
}

fn run_cmd(dir: &Path, prog: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(prog)
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("{prog}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr)
            .trim()
            .lines()
            .next()
            .unwrap_or("failed")
            .to_string())
    }
}

/// Inspect local git status, branch, ahead/behind, and recent commits for a repo checkout.
pub fn git_info(dir: Option<&Path>, branch: &str, remote: &str, base_branch: &str) -> RepoInfo {
    let Some(p) = dir else {
        return RepoInfo {
            error: Some("no checkout".into()),
            ..Default::default()
        };
    };
    let current = match run_cmd(p, "git", &["rev-parse", "--abbrev-ref", "HEAD"]) {
        Ok(s) => s,
        Err(e) => {
            return RepoInfo {
                error: Some(e),
                ..Default::default()
            };
        }
    };
    let dirty = run_cmd(p, "git", &["status", "--porcelain"])
        .map(|s| s.lines().filter(|l| !l.is_empty()).count())
        .unwrap_or(0);
    let base = format!("{remote}/{base_branch}");
    let branch_exists =
        !branch.is_empty() && run_cmd(p, "git", &["rev-parse", "--verify", branch]).is_ok();
    let target = if branch_exists { branch } else { "HEAD" };
    let (ahead, behind) = run_cmd(
        p,
        "git",
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{base}...{target}"),
        ],
    )
    .ok()
    .and_then(|s| {
        let mut it = s.split_whitespace();
        let b = it.next()?.parse().ok()?;
        let a = it.next()?.parse().ok()?;
        Some((Some(a), Some(b)))
    })
    .unwrap_or((None, None));
    let commits = run_cmd(
        p,
        "git",
        &[
            "log",
            "--oneline",
            "-n",
            "8",
            &format!("{base}..{target}"),
        ],
    )
    .map(|s| s.lines().map(String::from).collect())
    .unwrap_or_default();

    RepoInfo {
        current,
        dirty,
        branch_exists,
        ahead,
        behind,
        base,
        commits,
        error: None,
    }
}

/// Current authenticated forge user login (if configured & available).
pub fn me(ctx: &Ctx) -> Option<String> {
    match ctx.cfg.forge.kind {
        ForgeType::None => None,
        ForgeType::Github => run_cmd(
            &std::env::temp_dir(),
            "gh",
            &["api", "user", "--jq", ".login"],
        )
        .ok()
        .filter(|s| !s.is_empty()),
        ForgeType::Gitlab => run_cmd(&std::env::temp_dir(), "glab", &["api", "user"])
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.get("username")?.as_str().map(String::from)),
        ForgeType::Command => {
            let cmd = &ctx.cfg.forge.me_cmd;
            if cmd.is_empty() {
                return None;
            }
            let args: Vec<&str> = cmd[1..].iter().map(String::as_str).collect();
            run_cmd(&ctx.root, &cmd[0], &args)
                .ok()
                .filter(|s| !s.is_empty())
        }
    }
}

/// Fetch PR state and merge commit for `merge_wait`.
pub fn pr_state(ctx: &Ctx, url: &str) -> Result<(String, String)> {
    match ctx.cfg.forge.kind {
        ForgeType::None => bail!("forge is disabled (forge.type = none)"),
        ForgeType::Github => {
            let o = Command::new("gh")
                .args([
                    "pr",
                    "view",
                    url,
                    "--json",
                    "state,mergeCommit",
                    "-q",
                    r#"[.state, (.mergeCommit.oid // "")] | @tsv"#,
                ])
                .output()?;
            if !o.status.success() {
                bail!("{}", String::from_utf8_lossy(&o.stderr).trim());
            }
            let t = String::from_utf8_lossy(&o.stdout);
            let mut it = t.trim().split('\t');
            Ok((
                it.next().unwrap_or_default().to_uppercase(),
                it.next().unwrap_or_default().to_string(),
            ))
        }
        ForgeType::Gitlab => {
            let o = Command::new("glab")
                .args(["mr", "view", url, "-F", "json"])
                .output()?;
            if !o.status.success() {
                bail!("{}", String::from_utf8_lossy(&o.stderr).trim());
            }
            let v: Value = serde_json::from_slice(&o.stdout)?;
            let raw = v.get("state").and_then(Value::as_str).unwrap_or("opened");
            let state = match raw {
                "merged" => "MERGED",
                "closed" => "CLOSED",
                _ => "OPEN",
            };
            let sha = v
                .get("merge_commit_sha")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            Ok((state.into(), sha))
        }
        ForgeType::Command => {
            let info = pr_info_command(ctx, None, Some(url), "")?;
            Ok((info.state, info.merge_commit))
        }
    }
}

/// Fetch rich PR info (for the TUI PRs tab and cross-machine anchor discovery).
pub fn pr_info(
    ctx: &Ctx,
    repo_dir: Option<&Path>,
    pr_url: Option<&str>,
    branch: &str,
    alt_branches: &[String],
) -> Option<PrInfo> {
    match ctx.cfg.forge.kind {
        ForgeType::None => None,
        ForgeType::Github => pr_info_github(ctx, repo_dir, pr_url, branch, alt_branches),
        ForgeType::Gitlab => pr_info_gitlab(ctx, repo_dir, pr_url, branch),
        ForgeType::Command => pr_info_command(ctx, repo_dir, pr_url, branch).ok(),
    }
}

fn pr_info_github(
    ctx: &Ctx,
    repo_dir: Option<&Path>,
    pr_url: Option<&str>,
    branch: &str,
    alt_branches: &[String],
) -> Option<PrInfo> {
    let fields = "url,title,state,isDraft,reviewDecision,statusCheckRollup,author,body,mergeCommit";
    let dir = repo_dir.unwrap_or(&ctx.root);
    let json_text = if let Some(u) = pr_url.filter(|u| is_pr_url(u)) {
        run_cmd(dir, "gh", &["pr", "view", u, "--json", fields]).ok()?
    } else {
        let mut found = None;
        for b in std::iter::once(branch).chain(alt_branches.iter().map(String::as_str)) {
            if b.is_empty() {
                continue;
            }
            if let Ok(s) = run_cmd(dir, "gh", &["pr", "view", b, "--json", fields]) {
                found = Some(s);
                break;
            }
        }
        found?
    };
    let v: Value = serde_json::from_str(&json_text).ok()?;
    let body = v.get("body").and_then(Value::as_str).unwrap_or("");
    let mut failing = Vec::new();
    let mut has_pending = false;
    let mut count = 0usize;
    if let Some(arr) = v.get("statusCheckRollup").and_then(Value::as_array) {
        count = arr.len();
        for c in arr {
            let name = c
                .get("name")
                .or_else(|| c.get("context"))
                .and_then(Value::as_str)
                .unwrap_or("check");
            let conc = c
                .get("conclusion")
                .or_else(|| c.get("state"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let status = c.get("status").and_then(Value::as_str).unwrap_or("");
            if matches!(
                conc,
                "FAILURE" | "ERROR" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED"
            ) {
                failing.push(name.to_string());
            } else if status != "COMPLETED"
                && !matches!(conc, "SUCCESS" | "NEUTRAL" | "SKIPPED")
            {
                has_pending = true;
            }
        }
    }
    let checks = if count == 0 {
        "none"
    } else if !failing.is_empty() {
        "fail"
    } else if has_pending {
        "pending"
    } else {
        "pass"
    };
    Some(PrInfo {
        url: v.get("url").and_then(Value::as_str).unwrap_or("").into(),
        title: v.get("title").and_then(Value::as_str).unwrap_or("").into(),
        state: v.get("state").and_then(Value::as_str).unwrap_or("").into(),
        draft: v.get("isDraft").and_then(Value::as_bool).unwrap_or(false),
        review: v
            .get("reviewDecision")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into(),
        checks: checks.into(),
        failing,
        author: v
            .pointer("/author/login")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into(),
        merge_commit: v
            .pointer("/mergeCommit/oid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into(),
        briefs: block_stems(ctx, body),
        error: None,
    })
}

fn pr_info_gitlab(
    ctx: &Ctx,
    repo_dir: Option<&Path>,
    pr_url: Option<&str>,
    branch: &str,
) -> Option<PrInfo> {
    let dir = repo_dir.unwrap_or(&ctx.root);
    let target = pr_url.filter(|u| is_pr_url(u)).unwrap_or(branch);
    if target.is_empty() {
        return None;
    }
    let json_text = run_cmd(dir, "glab", &["mr", "view", target, "-F", "json"]).ok()?;
    let v: Value = serde_json::from_str(&json_text).ok()?;
    let raw = v.get("state").and_then(Value::as_str).unwrap_or("opened");
    let state = match raw {
        "merged" => "MERGED",
        "closed" => "CLOSED",
        _ => "OPEN",
    };
    let body = v.get("description").and_then(Value::as_str).unwrap_or("");
    Some(PrInfo {
        url: v.get("web_url").and_then(Value::as_str).unwrap_or("").into(),
        title: v.get("title").and_then(Value::as_str).unwrap_or("").into(),
        state: state.into(),
        draft: v.get("draft").and_then(Value::as_bool).unwrap_or(false),
        review: String::new(),
        checks: v
            .pointer("/head_pipeline/status")
            .and_then(Value::as_str)
            .unwrap_or("none")
            .into(),
        failing: Vec::new(),
        author: v
            .pointer("/author/username")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into(),
        merge_commit: v
            .get("merge_commit_sha")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into(),
        briefs: block_stems(ctx, body),
        error: None,
    })
}

fn pr_info_command(
    ctx: &Ctx,
    repo_dir: Option<&Path>,
    pr_url: Option<&str>,
    branch: &str,
) -> Result<PrInfo> {
    let cmd = &ctx.cfg.forge.view_cmd;
    if cmd.is_empty() {
        bail!("forge.view_cmd is not configured");
    }
    let dir = repo_dir.unwrap_or(&ctx.root);
    let dir_s = dir.to_string_lossy().to_string();
    let url_s = pr_url.unwrap_or("");
    let rendered: Vec<String> = cmd
        .iter()
        .map(|a| {
            template::fill(
                a,
                &[("url", url_s), ("branch", branch), ("repo_dir", &dir_s)],
            )
        })
        .collect();
    let args: Vec<&str> = rendered[1..].iter().map(String::as_str).collect();
    let out = run_cmd(dir, &rendered[0], &args).map_err(anyhow::Error::msg)?;
    let v: Value = serde_json::from_str(&out)?;
    let body = v.get("body").and_then(Value::as_str).unwrap_or("");
    Ok(PrInfo {
        url: v.get("url").and_then(Value::as_str).unwrap_or(url_s).into(),
        title: v.get("title").and_then(Value::as_str).unwrap_or("").into(),
        state: v
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("OPEN")
            .to_uppercase(),
        draft: v.get("draft").and_then(Value::as_bool).unwrap_or(false),
        review: v.get("review").and_then(Value::as_str).unwrap_or("").into(),
        checks: v
            .get("checks")
            .and_then(Value::as_str)
            .unwrap_or("none")
            .into(),
        failing: Vec::new(),
        author: v.get("author").and_then(Value::as_str).unwrap_or("").into(),
        merge_commit: v
            .get("merge_commit")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into(),
        briefs: block_stems(ctx, body),
        error: None,
    })
}

// --------------------------------------------------------------------------- pr-sync

pub fn briefs_block(ctx: &Ctx, paths: &[PathBuf]) -> Result<String> {
    let ps = &ctx.cfg.forge.pr_sync;
    let mut parts = vec![ps.start_marker.clone()];
    for f in paths {
        let stem = f.file_stem().unwrap_or_default().to_string_lossy();
        let text = std::fs::read_to_string(f)?;
        let item_mark = template::fill(&ps.item_marker, &[("stem", &stem)]);
        parts.push(format!(
            "{item_mark}\n<details><summary>Brief {stem}</summary>\n\n{}\n\n</details>\n<!-- /brief -->",
            text.trim()
        ));
    }
    parts.push(ps.end_marker.clone());
    Ok(parts.join("\n"))
}

pub fn block_stems(ctx: &Ctx, body: &str) -> Vec<String> {
    let ps = &ctx.cfg.forge.pr_sync;
    let (Some(a), Some(b)) = (body.find(&ps.start_marker), body.find(&ps.end_marker)) else {
        return vec![];
    };
    if b < a {
        return vec![];
    }
    let pattern = regex::escape(&ps.item_marker).replace(r"\{stem\}", r"(\S+)");
    let Ok(re) = Regex::new(&pattern) else {
        return vec![];
    };
    re.captures_iter(&body[a..b])
        .map(|c| c[1].to_string())
        .collect()
}

pub fn replace_block(ctx: &Ctx, body: &str, block: &str) -> String {
    let ps = &ctx.cfg.forge.pr_sync;
    match (body.find(&ps.start_marker), body.find(&ps.end_marker)) {
        (Some(a), Some(b)) if b > a => {
            format!("{}{block}{}", &body[..a], &body[b + ps.end_marker.len()..])
        }
        _ => format!("{}\n\n{block}\n", body.trim_end()),
    }
}

/// Sync sent briefs into PR/MR description. Returns `Ok(None)` when disabled or no PR URL.
pub fn sync_pr_body(ctx: &Ctx, pr: Option<&str>, paths: &[PathBuf], out: &mut Vec<String>) -> Result<Option<bool>> {
    if ctx.cfg.forge.kind == ForgeType::None || !ctx.cfg.forge.pr_sync.enabled {
        return Ok(None);
    }
    let Some(pr) = pr.filter(|p| is_pr_url(p)) else {
        out.push(format!(
            "pr-sync skipped: --pr is not a PR URL ({})",
            pr.unwrap_or("None")
        ));
        return Ok(None);
    };
    let block = briefs_block(ctx, paths)?;
    let res = match ctx.cfg.forge.kind {
        ForgeType::Github => (|| -> Result<()> {
            let view = Command::new("gh")
                .args(["pr", "view", pr, "--json", "body", "-q", ".body"])
                .output()?;
            if !view.status.success() {
                bail!("{}", String::from_utf8_lossy(&view.stderr).trim());
            }
            let body = replace_block(ctx, &String::from_utf8_lossy(&view.stdout), &block);
            let mut child = Command::new("gh")
                .args(["pr", "edit", pr, "--body-file", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()?;
            std::io::Write::write_all(
                &mut child.stdin.take().context("gh stdin")?,
                body.as_bytes(),
            )?;
            let o = child.wait_with_output()?;
            if !o.status.success() {
                bail!("{}", String::from_utf8_lossy(&o.stderr).trim());
            }
            Ok(())
        })(),
        ForgeType::Gitlab => (|| -> Result<()> {
            let view = Command::new("glab")
                .args(["mr", "view", pr, "-F", "json"])
                .output()?;
            if !view.status.success() {
                bail!("{}", String::from_utf8_lossy(&view.stderr).trim());
            }
            let v: Value = serde_json::from_slice(&view.stdout)?;
            let cur = v.get("description").and_then(Value::as_str).unwrap_or("");
            let body = replace_block(ctx, cur, &block);
            let o = Command::new("glab")
                .args(["mr", "update", pr, "--description", &body])
                .output()?;
            if !o.status.success() {
                bail!("{}", String::from_utf8_lossy(&o.stderr).trim());
            }
            Ok(())
        })(),
        ForgeType::Command => (|| -> Result<()> {
            let cmd = &ctx.cfg.forge.edit_body_cmd;
            if cmd.is_empty() {
                bail!("forge.edit_body_cmd is not configured");
            }
            let rendered: Vec<String> = cmd
                .iter()
                .map(|a| template::fill(a, &[("url", pr)]))
                .collect();
            let mut child = Command::new(&rendered[0])
                .args(&rendered[1..])
                .current_dir(&ctx.root)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()?;
            std::io::Write::write_all(
                &mut child.stdin.take().context("edit_body_cmd stdin")?,
                block.as_bytes(),
            )?;
            let o = child.wait_with_output()?;
            if !o.status.success() {
                bail!("{}", String::from_utf8_lossy(&o.stderr).trim());
            }
            Ok(())
        })(),
        ForgeType::None => Ok(()),
    };
    match res {
        Ok(()) => {
            out.push(format!("pr-sync: {} brief(s) in {pr}", paths.len()));
            Ok(Some(true))
        }
        Err(e) => {
            eprintln!("WARNING pr-sync failed: {e}");
            Ok(Some(false))
        }
    }
}
