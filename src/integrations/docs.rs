//! Documentation / knowledge sync integration (`git_log`, `command`, `none`).

use crate::config::schema::DocsSyncType;
use crate::workspace::Ctx;
use regex::Regex;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug)]
pub struct Story {
    pub id: String,
    pub path: String,
    pub jira: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Push {
    Pushed,
    Uncommitted,
    Unpushed,
    Behind(u32),
    Unknown,
}

pub struct Log {
    entries: Vec<(String, String)>,
    pub push: Push,
    stories: Vec<Story>,
}

#[derive(Clone, Debug, Default)]
pub struct SyncState {
    pub synced: Vec<(String, String)>,
    pub missing: Vec<String>,
}

impl SyncState {
    pub fn total(&self) -> usize {
        self.synced.len() + self.missing.len()
    }

    pub fn complete(&self) -> bool {
        self.total() > 0 && self.missing.is_empty()
    }

    pub fn last(&self) -> Option<&str> {
        self.synced.iter().map(|(_, d)| d.as_str()).max()
    }

    pub fn label(&self, push: &Push) -> String {
        let base = if self.total() == 0 {
            return String::new();
        } else if self.complete() {
            format!("synced {}", self.last().unwrap_or_default())
        } else if self.synced.is_empty() {
            "not synced".into()
        } else {
            format!("partial {}/{}", self.synced.len(), self.total())
        };
        match push {
            Push::Uncommitted if !self.synced.is_empty() => format!("{base}, uncommitted"),
            Push::Unpushed if !self.synced.is_empty() => format!("{base}, unpushed"),
            Push::Behind(n) if !self.complete() => format!("{base} (docs {n} behind origin)"),
            _ => base,
        }
    }
}

pub fn enabled(ctx: &Ctx) -> bool {
    ctx.cfg.docs_sync.kind != DocsSyncType::None
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Optional fast-forward pull of the docs/wiki repo when starting/reopening sessions.
pub fn pull_on_start(ctx: &Ctx) -> Option<String> {
    if ctx.cfg.docs_sync.kind != DocsSyncType::GitLog || !ctx.cfg.docs_sync.auto_pull_on_start {
        return None;
    }
    let repo = ctx.resolve_rel(&ctx.cfg.docs_sync.repo_dir);
    let top = git(&repo, &["rev-parse", "--show-toplevel"])
        .and_then(|t| Path::new(&t).canonicalize().ok());
    if top.is_none() || top != repo.canonicalize().ok() {
        return Some("docs: no checkout, not pulled".into());
    }
    let fetched = Command::new("git")
        .args(["fetch", "-q", "origin"])
        .current_dir(&repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success());
    if !fetched {
        return Some("docs: fetch failed, using local copy".into());
    }
    let upstream = git(&repo, &["rev-parse", "--abbrev-ref", "origin/HEAD"])
        .unwrap_or_else(|| "origin/main".into());
    let branch = upstream.trim_start_matches("origin/").to_string();
    let kept = |why: &str| format!("docs: {why}, not pulled from {upstream}");
    if git(&repo, &["status", "--porcelain", "--untracked-files=no"])
        .is_none_or(|s| !s.is_empty())
    {
        return Some(kept("local changes"));
    }
    if git(&repo, &["merge-base", "--is-ancestor", "HEAD", &upstream]).is_none() {
        return Some(kept("commits not on origin"));
    }
    match git(&repo, &["symbolic-ref", "-q", "--short", "HEAD"]) {
        Some(b) if b != branch => return Some(kept(&format!("on branch {b}"))),
        Some(_) => {}
        None => {
            if git(&repo, &["checkout", "-q", &branch]).is_none() {
                return Some(kept(&format!("cannot check out {branch}")));
            }
        }
    }
    if git(&repo, &["merge", "--ff-only", "-q", &upstream]).is_none() {
        return Some(kept(&format!("{branch} has diverged")));
    }
    let head = git(&repo, &["rev-parse", "--short", "HEAD"]).unwrap_or_default();
    Some(format!("docs: up to date with {upstream} ({head})"))
}

fn load_stories(ctx: &Ctx) -> Vec<Story> {
    let Some(dir_name) = &ctx.cfg.docs_sync.stories_dir else {
        return Vec::new();
    };
    let jira = Regex::new(r"(?m)^jira:\s*(\S+)").unwrap();
    let id = Regex::new(r"(?m)^id:\s*(\S+)").unwrap();
    let mut out: Vec<Story> = std::fs::read_dir(ctx.resolve_rel(dir_name))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let text = std::fs::read_to_string(e.path()).ok()?;
            Some(Story {
                jira: jira.captures(&text)?[1].to_string(),
                id: id
                    .captures(&text)
                    .map(|c| c[1].to_string())
                    .unwrap_or_default(),
                path: format!("{dir_name}/{}", e.file_name().to_string_lossy()),
            })
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn push_state(repo: &Path, log_rel: &str) -> Push {
    let Some(status) = git(repo, &["status", "--porcelain", "--", log_rel]) else {
        return Push::Unknown;
    };
    if !status.is_empty() {
        return Push::Uncommitted;
    }
    let upstream = git(repo, &["rev-parse", "--abbrev-ref", "@{u}"])
        .or_else(|| git(repo, &["rev-parse", "--abbrev-ref", "origin/HEAD"]))
        .unwrap_or_else(|| "origin/main".into());
    let pushed = git(repo, &["branch", "-r", "--contains", "HEAD"]).is_some_and(|s| !s.is_empty());
    if !pushed {
        return Push::Unpushed;
    }
    match git(repo, &["rev-list", "--count", &format!("HEAD..{upstream}")])
        .and_then(|n| n.parse::<u32>().ok())
    {
        Some(n) if n > 0 => Push::Behind(n),
        Some(_) => Push::Pushed,
        None => Push::Unknown,
    }
}

impl Log {
    pub fn load(ctx: &Ctx) -> Log {
        if ctx.cfg.docs_sync.kind != DocsSyncType::GitLog {
            return Log {
                entries: Vec::new(),
                push: Push::Unknown,
                stories: Vec::new(),
            };
        }
        let repo = ctx.resolve_rel(&ctx.cfg.docs_sync.repo_dir);
        let log_path = ctx.resolve_rel(&ctx.cfg.docs_sync.log_file);
        let text = std::fs::read_to_string(&log_path).unwrap_or_default();
        let re = Regex::new(&ctx.cfg.docs_sync.entry_regex)
            .unwrap_or_else(|_| Regex::new(r"^## \[(\d{4}-\d{2}-\d{2})\]").unwrap());
        let entries = text
            .lines()
            .filter_map(|l| re.captures(l).map(|c| (c[1].to_string(), l.to_string())))
            .collect();
        let log_rel = log_path
            .strip_prefix(&repo)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "log.md".into());
        Log {
            entries,
            push: push_state(&repo, &log_rel),
            stories: load_stories(ctx),
        }
    }

    pub fn sync(&self, tickets: &BTreeSet<String>) -> SyncState {
        let mut out = SyncState::default();
        for key in tickets {
            let names: Vec<Regex> = std::iter::once(key.as_str())
                .chain(
                    self.stories
                        .iter()
                        .filter(|s| &s.jira == key)
                        .map(|s| s.id.as_str()),
                )
                .filter(|n| !n.is_empty())
                .filter_map(|n| Regex::new(&format!(r"\b{}\b", regex::escape(n))).ok())
                .collect();
            match self
                .entries
                .iter()
                .filter(|(_, l)| names.iter().any(|r| r.is_match(l)))
                .map(|(d, _)| d.clone())
                .max()
            {
                Some(d) => out.synced.push((key.clone(), d)),
                None => out.missing.push(key.clone()),
            }
        }
        out
    }
}
