//! Brief parsing: markdown files with YAML front matter (`ticket`, `repo`, `after`, `kind`).

use crate::config::schema::{FrontMatterCondition, GitConfig, LaneConfig, LaneKind};
use crate::config::template;
use crate::workspace::Ctx;
use anyhow::{Context, Result, bail};
use indexmap::IndexMap;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[derive(Clone, Debug)]
pub struct Brief {
    pub stem: String,
    pub path: PathBuf,
    pub ticket: String,
    pub repo: String,
    pub kind: String,
    pub after: Vec<String>,
    /// Branch computed from `git.branch_templates` and brief metadata.
    pub branch: String,
}

static FRONT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)\A---\r?\n(.*?)\r?\n---\r?\n").unwrap());
static TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^# (.+)$").unwrap());
static NON_SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").unwrap());

/// `key: value` lines from `---` front matter (`# comments` stripped).
pub fn front_matter(text: &str) -> IndexMap<String, String> {
    let mut meta = IndexMap::new();
    if let Some(m) = FRONT.captures(text) {
        for line in m[1].lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once(':') {
                meta.insert(
                    k.trim().into(),
                    v.split('#').next().unwrap_or("").trim().trim_matches('"').trim_matches('\'').into(),
                );
            }
        }
    }
    meta
}

/// Read front matter of `artifacts_dir/<anchor>/<file>` if it exists.
pub fn read_artifact_front_matter(ctx: &Ctx, anchor: &str, file: &str) -> IndexMap<String, String> {
    std::fs::read_to_string(ctx.artifacts_dir(anchor).join(file))
        .ok()
        .map(|t| front_matter(&t))
        .unwrap_or_default()
}

/// Evaluate a declarative `FrontMatterCondition` (used for `skip_if`).
pub fn matches_condition(ctx: &Ctx, anchor: &str, cond: &FrontMatterCondition) -> bool {
    let fm = read_artifact_front_matter(ctx, anchor, &cond.file);
    fm.get(&cond.front_matter_key)
        .is_some_and(|v| v.eq_ignore_ascii_case(&cond.equals))
}

pub fn parse_brief_text(path: &Path, text: &str, git: &GitConfig) -> Brief {
    let meta = front_matter(text);
    let get = |k: &str| meta.get(k).cloned().unwrap_or_default();
    let after = get("after")
        .trim_matches(|c| c == '[' || c == ']')
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    let title = TITLE
        .captures(text)
        .map(|c| c[1].to_string())
        .unwrap_or_default();
    let parts: Vec<&str> = title.split(&git.title_separator).collect();
    let summary = if parts.len() >= 2 { parts[1] } else { "" };
    let mut slug = NON_SLUG
        .replace_all(&summary.to_lowercase(), "-")
        .trim_matches('-')
        .to_string();
    if slug.len() > git.slug_max_len {
        let cut = &slug[..git.slug_max_len];
        slug = cut
            .rsplit_once('-')
            .map(|(a, _)| a)
            .unwrap_or(cut)
            .to_string();
    }
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let ticket = {
        let t = get("ticket");
        if t.is_empty() { stem.clone() } else { t }
    };
    let repo = {
        let r = get("repo");
        if r.is_empty() {
            "default".into()
        } else {
            r
        }
    };
    let kind = get("kind");
    let tpl = git
        .branch_templates
        .get(&kind)
        .or_else(|| git.branch_templates.get("default"))
        .map(String::as_str)
        .unwrap_or("feature/{ticket}-{slug}");
    let raw_branch = template::fill(
        tpl,
        &[
            ("ticket", &ticket),
            ("slug", &slug),
            ("repo", &repo),
            ("stem", &stem),
        ],
    );
    let branch = raw_branch.trim_end_matches('-').to_string();
    Brief {
        stem,
        path: path.to_path_buf(),
        ticket,
        repo,
        kind,
        after,
        branch,
    }
}

pub fn has_brief_files(dir: &Path, lane: &LaneConfig) -> bool {
    let contract = lane.contract_file.as_deref().unwrap_or("");
    let gate = lane.gate_file.as_deref().unwrap_or("");
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            is_brief_filename(&n, contract, gate)
        })
}

fn is_brief_filename(name: &str, contract: &str, gate: &str) -> bool {
    if !name.ends_with(".md") {
        return false;
    }
    if name == contract || name == gate || name == "retrospective.md" {
        return false;
    }
    let stem = name.trim_end_matches(".md");
    stem.contains('-') || !contract.is_empty()
}

/// Load all briefs of `anchor` keyed by stem in sorted filename order.
/// Staged lanes still in their pre-DAG phase (no contract yet) return an empty map.
pub fn load_briefs(ctx: &Ctx, anchor: &str) -> Result<IndexMap<String, Brief>> {
    let lane_id = ctx.lane_of_anchor(anchor);
    let lane = ctx.lane_cfg(&lane_id)?;
    let d = ctx.artifacts_dir(anchor);
    let contract = lane.contract_file.as_deref().unwrap_or("");
    let gate = lane.gate_file.as_deref().unwrap_or("");

    if !contract.is_empty() && !d.join(contract).exists() {
        if lane.kind == LaneKind::Staged {
            return Ok(IndexMap::new());
        }
        bail!("missing {}", d.join(contract).display());
    }
    if !d.is_dir() {
        if lane.kind == LaneKind::Staged {
            return Ok(IndexMap::new());
        }
        bail!("missing artifacts directory {}", d.display());
    }

    let mut files: Vec<PathBuf> = std::fs::read_dir(&d)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy();
            if !n.ends_with(".md") || n == contract || n == gate || n == "retrospective.md" {
                return false;
            }
            if !contract.is_empty() {
                n.trim_end_matches(".md").contains('-')
            } else {
                true
            }
        })
        .collect();
    files.sort();
    let mut out = IndexMap::new();
    for f in files {
        let text = std::fs::read_to_string(&f).with_context(|| format!("read {}", f.display()))?;
        let b = parse_brief_text(&f, &text, &ctx.cfg.git);
        out.insert(b.stem.clone(), b);
    }
    Ok(out)
}

static NEW_BRANCH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(new|another|separate|fresh)\s+(branch|pr|pull request)\b").unwrap()
});
static NEGATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(not|never|no|don't|do not|must not|without)\b").unwrap());

static PRECLEAR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(expected|acceptable|intended|fine|ok)\s+(deviation|violation)\b|\b(do not|don't)\s+flag\b|\bignore\s+(this|the)\s+(violation|deviation)\b",
    )
    .unwrap()
});

/// First line of a brief that demands a new branch or PR (negated reminders pass).
pub fn new_branch_demand(text: &str) -> Option<String> {
    text.lines()
        .find(|l| NEW_BRANCH.is_match(l) && !NEGATION.is_match(l))
        .map(|l| l.trim().to_string())
}

/// First match in a brief that attempts to pre-clear a downstream verification/review agent.
pub fn preclear_demand(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let trimmed = l.trim();
        // Skip documentation/rule lines that prohibit pre-clearing.
        if trimmed.to_ascii_lowercase().contains("never say")
            || trimmed.to_ascii_lowercase().contains("never tell")
            || trimmed.to_ascii_lowercase().contains("pre-clear nothing")
        {
            return None;
        }
        PRECLEAR.find(trimmed).map(|m| m.as_str().to_string())
    })
}
