//! Configurable retrospective & cost analytics (`poulpe retro <anchor>`).
//!
//! Scans local agent transcripts (Claude Code, Antigravity, Codex), maps them to configured
//! lifecycle phases, computes token usage, API-equivalent cost from `retro.pricing`, and
//! engaged time, and writes the figures between configurable markers in the retro markdown file
//! while preserving any human/master narrative outside the markers.

use crate::agents::claude::{first_user_text, project_name, projects_dir};
use crate::config::schema::ModelPrice;
use crate::config::template;
use crate::integrations::forge;
use crate::workspace::brief::load_briefs;
use crate::workspace::state::{has_state, load_state_raw, receipts};
use crate::workspace::{Ctx, parse_rfc3339};
use anyhow::Result;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default)]
struct Req {
    model: String,
    input: u64,
    output: u64,
    cache_read: u64,
    w5: u64,
    w1h: u64,
}

#[derive(Clone, Debug, Default)]
struct UsageTotals {
    sessions: usize,
    prompts: usize,
    requests: usize,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    engaged_secs: i64,
    cost_usd: f64,
    unknown_models: Vec<String>,
}

impl UsageTotals {
    fn add_req(&mut self, r: &Req, pricing: &indexmap::IndexMap<String, ModelPrice>) {
        self.requests += 1;
        self.input += r.input;
        self.output += r.output;
        self.cache_read += r.cache_read;
        self.cache_write += r.w5 + r.w1h;
        if let Some(p) = find_price(pricing, &r.model) {
            let m = 1_000_000.0;
            self.cost_usd += (r.input as f64 / m) * p.input
                + (r.output as f64 / m) * p.output
                + (r.cache_read as f64 / m) * p.cache_read
                + (r.w5 as f64 / m) * (p.input * p.cache_write_5m_mult)
                + (r.w1h as f64 / m) * (p.input * p.cache_write_1h_mult);
        } else if !r.model.is_empty() && !self.unknown_models.contains(&r.model) {
            self.unknown_models.push(r.model.clone());
        }
    }

    fn merge(&mut self, other: &UsageTotals) {
        self.sessions += other.sessions;
        self.prompts += other.prompts;
        self.requests += other.requests;
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.engaged_secs += other.engaged_secs;
        self.cost_usd += other.cost_usd;
        for m in &other.unknown_models {
            if !self.unknown_models.contains(m) {
                self.unknown_models.push(m.clone());
            }
        }
    }
}

pub fn find_price<'a>(
    pricing: &'a indexmap::IndexMap<String, ModelPrice>,
    model: &str,
) -> Option<&'a ModelPrice> {
    pricing
        .iter()
        .filter(|(prefix, _)| model.starts_with(prefix.as_str()))
        .max_by_key(|(prefix, _)| prefix.len())
        .map(|(_, p)| p)
}

fn engaged_seconds(mut stamps: Vec<i64>, cap: i64) -> i64 {
    stamps.sort_unstable();
    stamps.dedup();
    stamps
        .windows(2)
        .map(|w| (w[1] - w[0]).clamp(0, cap))
        .sum()
}

fn scan_claude_transcript(
    path: &Path,
    cap: i64,
    pricing: &indexmap::IndexMap<String, ModelPrice>,
) -> UsageTotals {
    let Ok(text) = std::fs::read_to_string(path) else {
        return UsageTotals::default();
    };
    let mut reqs: HashMap<String, Req> = HashMap::new();
    let mut stamps = Vec::new();
    let mut prompts = 0usize;

    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(ts) = v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339)
        {
            stamps.push(ts);
        }
        let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "user" {
            prompts += 1;
            continue;
        }
        if kind != "assistant" {
            continue;
        }
        let Some(msg) = v.get("message") else {
            continue;
        };
        let Some(usage) = msg.get("usage") else {
            continue;
        };
        let req_id = v
            .get("requestId")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let u = |k: &str| usage.get(k).and_then(Value::as_u64).unwrap_or(0);
        let r = Req {
            model: msg
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            input: u("input_tokens"),
            output: u("output_tokens"),
            cache_read: u("cache_read_input_tokens"),
            w5: usage
                .pointer("/cache_creation/ephemeral_5m_input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| u("cache_creation_input_tokens")),
            w1h: usage
                .pointer("/cache_creation/ephemeral_1h_input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        };
        reqs.insert(req_id, r);
    }

    let mut totals = UsageTotals {
        sessions: 1,
        prompts,
        engaged_secs: engaged_seconds(stamps, cap),
        ..Default::default()
    };
    for r in reqs.values() {
        totals.add_req(r, pricing);
    }
    totals
}

/// Find Claude transcript files in `cwd` matching `anchor` in their seed prompt.
fn find_claude_transcripts(cwd: &Path, anchor: &str) -> Vec<PathBuf> {
    let Some(dir) = projects_dir().map(|p| p.join(project_name(cwd))) else {
        return Vec::new();
    };
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .filter(|p| first_user_text(p).is_some_and(|t| t.contains(anchor)))
        .collect()
}

/// Find Antigravity transcript matching a known `conversation_id`.
fn scan_agy_transcript(
    conv_id: &str,
    cap: i64,
    pricing: &indexmap::IndexMap<String, ModelPrice>,
) -> Option<UsageTotals> {
    let home = std::env::var_os("HOME")?;
    let path = PathBuf::from(home)
        .join(".gemini/antigravity-cli/brain")
        .join(conv_id)
        .join(".system_generated/logs/transcript.jsonl");
    let text = std::fs::read_to_string(&path).ok()?;
    let mut stamps = Vec::new();
    let mut prompts = 0usize;
    let mut totals = UsageTotals {
        sessions: 1,
        ..Default::default()
    };
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(ts) = v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339)
        {
            stamps.push(ts);
        }
        if v.get("role").and_then(Value::as_str) == Some("user") {
            prompts += 1;
        }
        if let Some(u) = v.get("usage") {
            let req = Req {
                model: v
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                input: u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
                output: u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
                cache_read: u
                    .get("cache_read_input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                w5: 0,
                w1h: 0,
            };
            totals.add_req(&req, pricing);
        }
    }
    totals.prompts = prompts;
    totals.engaged_secs = engaged_seconds(stamps, cap);
    Some(totals)
}

fn fmt_dur(secs: i64) -> String {
    let m = secs / 60;
    if m < 60 {
        format!("{m}m")
    } else {
        format!("{}h {:02}m", m / 60, m % 60)
    }
}

fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn retro_path(ctx: &Ctx, anchor: &str) -> PathBuf {
    let rel = template::fill(&ctx.cfg.retro.output_file, &[("anchor", anchor)]);
    ctx.resolve_rel(&rel)
}

pub fn run(ctx: &Ctx, anchor: &str) -> Result<Vec<String>> {
    if !ctx.cfg.retro.enabled {
        return Ok(vec!["retro is disabled in config".into()]);
    }
    let briefs = load_briefs(ctx, anchor).unwrap_or_default();
    let rc = receipts(ctx, anchor);
    let st = if has_state(ctx, anchor) {
        load_state_raw(ctx, anchor).ok()
    } else {
        None
    };
    let live_map = crate::workspace::state::live(ctx, anchor);
    let cap = ctx.cfg.retro.engaged_cap_seconds;
    let pricing = &ctx.cfg.retro.pricing;

    let mut missing: Vec<String> = Vec::new();
    let mut master_totals = UsageTotals::default();

    // Scan master transcripts (Claude or Antigravity)
    if let Some(l) = live_map.get("master")
        && let Some(sid) = &l.session
        && let Some(t) = scan_agy_transcript(sid, cap, pricing)
    {
        master_totals.merge(&t);
    }
    for f in find_claude_transcripts(&ctx.root, anchor) {
        master_totals.merge(&scan_claude_transcript(&f, cap, pricing));
    }
    if master_totals.sessions == 0 {
        missing.push(format!(
            "MISSING master: no local transcript found for {anchor}"
        ));
    }

    // Per-worker totals + PR status
    let mut worker_totals: BTreeMap<String, (UsageTotals, String, String)> = BTreeMap::new();
    let mut repos: Vec<String> = briefs
        .values()
        .map(|b| b.repo.clone())
        .collect();
    if let Some(s) = &st {
        for w in s.workers.keys() {
            if !repos.contains(w) {
                repos.push(w.clone());
            }
        }
    }
    repos.sort();
    repos.dedup();

    let mut impl_totals = UsageTotals::default();
    for repo in &repos {
        let mut t = UsageTotals::default();
        if let Some(l) = live_map.get(repo)
            && let Some(sid) = &l.session
            && let Some(agy) = scan_agy_transcript(sid, cap, pricing)
        {
            t.merge(&agy);
        }
        if let Ok(dir) = ctx.find_repo(repo) {
            for f in find_claude_transcripts(&dir, anchor) {
                t.merge(&scan_claude_transcript(&f, cap, pricing));
            }
        }
        if t.sessions == 0 {
            missing.push(format!(
                "MISSING worker `{repo}`: no local transcript found on this machine"
            ));
        }
        let pr_url = briefs
            .values()
            .filter(|b| &b.repo == repo)
            .filter_map(|b| rc.get(&b.stem))
            .filter_map(|r| r.pr.clone())
            .next_back()
            .unwrap_or_else(|| "-".into());
        let pr_state = if forge::is_pr_url(&pr_url) {
            forge::pr_state(ctx, &pr_url)
                .map(|(s, _)| s)
                .unwrap_or_else(|_| "UNKNOWN".into())
        } else {
            "-".into()
        };
        impl_totals.merge(&t);
        worker_totals.insert(repo.clone(), (t, pr_state, pr_url));
    }

    // Build markdown block
    let start = &ctx.cfg.retro.markers.start;
    let end = &ctx.cfg.retro.markers.end;
    let mut md = Vec::new();
    md.push(start.clone());
    md.push(format!("## Figures — {anchor}"));
    md.push(String::new());
    md.push("### Workers & PRs".into());
    md.push("| Worker | Sessions | Engaged | Prompts | Tokens (in/out/cache) | Cost (USD) | PR |".into());
    md.push("|---|---:|---:|---:|---|---:|---|".into());
    for (repo, (t, pr_st, pr_url)) in &worker_totals {
        md.push(format!(
            "| `{repo}` | {} | {} | {} | {} / {} / {} | ${:.2} | {} ({}) |",
            t.sessions,
            fmt_dur(t.engaged_secs),
            t.prompts,
            fmt_tokens(t.input),
            fmt_tokens(t.output),
            fmt_tokens(t.cache_read + t.cache_write),
            t.cost_usd,
            pr_st,
            pr_url
        ));
    }
    md.push(String::new());
    md.push("### Cost by Phase".into());
    md.push("| Phase | Sessions | Engaged | Requests | Cost (USD) |".into());
    md.push("|---|---:|---:|---:|---:|".into());
    let mut grand = UsageTotals::default();
    for phase in &ctx.cfg.retro.phases {
        let t = match phase.role.as_deref() {
            Some("master") => master_totals.clone(),
            Some("worker") => impl_totals.clone(),
            _ => UsageTotals::default(),
        };
        grand.merge(&t);
        md.push(format!(
            "| {} | {} | {} | {} | ${:.2} |",
            phase.label,
            t.sessions,
            fmt_dur(t.engaged_secs),
            t.requests,
            t.cost_usd
        ));
    }
    md.push(format!(
        "| **Total (local data)** | **{}** | **{}** | **{}** | **${:.2}** |",
        grand.sessions,
        fmt_dur(grand.engaged_secs),
        grand.requests,
        grand.cost_usd
    ));
    if !missing.is_empty() {
        md.push(String::new());
        md.push("### Missing Data".into());
        for m in &missing {
            md.push(format!("- {m}"));
        }
    }
    md.push(String::new());
    md.push(format!(
        "_Method: engaged time caps gaps at {}s; costs computed from configured `retro.pricing` table._",
        cap
    ));
    md.push(end.clone());
    let block = md.join("\n");

    let path = retro_path(ctx, anchor);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let final_text = if let Ok(existing) = std::fs::read_to_string(&path) {
        match (existing.find(start.as_str()), existing.find(end.as_str())) {
            (Some(a), Some(b)) if b > a => {
                format!("{}{block}{}", &existing[..a], &existing[b + end.len()..])
            }
            _ => format!("{}\n\n{block}\n", existing.trim_end()),
        }
    } else {
        format!("# Retrospective — {anchor}\n\n{block}\n\n## How it went\n\n")
    };
    std::fs::write(&path, final_text)?;

    let mut out = vec![format!("wrote {}", path.display())];
    out.extend(missing);
    Ok(out)
}
