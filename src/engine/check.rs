//! Deterministic brief & contract validation (`poulpe check <ANCHOR>`) and dispatch guardrails.

use crate::config::schema::{LaneConfig, Topology};
use crate::engine::plan;
use crate::workspace::Ctx;
use crate::workspace::brief::{
    Brief, front_matter, load_briefs, new_branch_demand, preclear_demand,
};
use crate::workspace::state::load_state;
use anyhow::{Result, bail};
use indexmap::IndexMap;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default)]
pub struct CheckReport {
    pub anchor: String,
    pub lane_id: String,
    pub brief_count: usize,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl CheckReport {
    pub fn is_ok(&self, strict: bool) -> bool {
        self.errors.is_empty() && (!strict || self.warnings.is_empty())
    }

    pub fn format_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        for w in &self.warnings {
            out.push(format!("WARN   {w}"));
        }
        for e in &self.errors {
            out.push(format!("ERROR  {e}"));
        }
        let verdict = if self.errors.is_empty() { "OK" } else { "FAIL" };
        out.push(format!(
            "{verdict} {} ({}): {} brief(s), {} error(s), {} warning(s)",
            self.anchor,
            self.lane_id,
            self.brief_count,
            self.errors.len(),
            self.warnings.len()
        ));
        out
    }
}

/// Enforce the contract approval gate before dispatching workers.
///
/// - Explicit `status: draft` is **always** blocked (even when `require_approved_contract` is `false`).
/// - Missing or other non-`approved` statuses are blocked only when `dispatch.require_approved_contract` is `true`.
pub fn check_contract_gate(ctx: &Ctx, anchor: &str, lane: &LaneConfig) -> Result<()> {
    let contract_name = lane.contract_file.as_deref().unwrap_or("");
    if contract_name.is_empty() {
        return Ok(());
    }
    let path = ctx.artifacts_dir(anchor).join(contract_name);
    if !path.is_file() {
        bail!(
            "missing {} (run `poulpe check {anchor}` or pass `--force` on human say-so)",
            path.display()
        );
    }
    let text = std::fs::read_to_string(&path)?;
    if text.trim().is_empty() {
        bail!("{} is empty", path.display());
    }
    let fm = front_matter(&text);
    let status = fm.get("status").map(|s| s.trim()).unwrap_or("");
    if status.eq_ignore_ascii_case("draft") {
        bail!(
            "{contract_name} has `status: draft`: get explicit human approval and set `status: approved` before sending (or pass `--force` on human say-so)"
        );
    }
    if ctx.cfg.dispatch.require_approved_contract && !status.eq_ignore_ascii_case("approved") {
        let found = if status.is_empty() {
            "(missing)"
        } else {
            status
        };
        bail!(
            "{contract_name} requires `status: approved` (`dispatch.require_approved_contract: true`, found `{found}`)"
        );
    }
    Ok(())
}

/// Find dependency cycles in `briefs` via `after:` edges. Returns one cycle path per distinct cycle.
pub fn detect_cycles(briefs: &IndexMap<String, Brief>) -> Vec<Vec<String>> {
    // 0 = unvisited, 1 = visiting, 2 = visited
    let mut color: BTreeMap<&str, u8> = BTreeMap::new();
    let mut stack: Vec<String> = Vec::new();
    let mut cycles: Vec<Vec<String>> = Vec::new();
    let mut seen_keys: BTreeSet<String> = BTreeSet::new();

    fn dfs<'a>(
        node: &'a str,
        briefs: &'a IndexMap<String, Brief>,
        color: &mut BTreeMap<&'a str, u8>,
        stack: &mut Vec<String>,
        cycles: &mut Vec<Vec<String>>,
        seen_keys: &mut BTreeSet<String>,
    ) {
        color.insert(node, 1);
        stack.push(node.to_string());
        if let Some(b) = briefs.get(node) {
            for dep in &b.after {
                let Some((dep_key, _)) = briefs.get_key_value(dep) else {
                    continue;
                };
                match color.get(dep_key.as_str()).copied().unwrap_or(0) {
                    0 => dfs(dep_key.as_str(), briefs, color, stack, cycles, seen_keys),
                    1 => {
                        if let Some(pos) = stack.iter().position(|x| x == dep_key) {
                            let mut cyc = stack[pos..].to_vec();
                            cyc.push(dep_key.clone());
                            // Canonicalize cycle key to avoid duplicates
                            let mut sorted = stack[pos..].to_vec();
                            sorted.sort();
                            let key = sorted.join("|");
                            if seen_keys.insert(key) {
                                cycles.push(cyc);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        stack.pop();
        color.insert(node, 2);
    }

    for stem in briefs.keys() {
        if color.get(stem.as_str()).copied().unwrap_or(0) == 0 {
            dfs(
                stem.as_str(),
                briefs,
                &mut color,
                &mut stack,
                &mut cycles,
                &mut seen_keys,
            );
        }
    }
    cycles
}

/// Extract markdown section body under `## <heading>` (case-insensitive heading match).
fn markdown_section<'a>(text: &'a str, heading: &str) -> &'a str {
    let target = heading.to_ascii_lowercase();
    let mut start: Option<usize> = None;
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("## ") {
            if let Some(s) = start {
                return &text[s..offset];
            }
            if rest.trim().to_ascii_lowercase() == target {
                start = Some(offset + line.len());
            }
        }
        offset += line.len();
    }
    match start {
        Some(s) => &text[s..],
        None => "",
    }
}

/// Remove sections that list non-owned/out-of-scope items before scanning a brief for owned IDs.
fn strip_non_owned_sections(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut skip = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("## ") {
            let h = rest.trim().to_ascii_lowercase();
            skip = h.contains("not owned") || h.contains("out of scope");
        }
        if !skip {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn has_service_map_pages(ctx: &Ctx) -> bool {
    let dir = ctx.service_map_dir();
    std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.ends_with(".md")
                && !matches!(
                    name.to_ascii_lowercase().as_str(),
                    "index.md" | "conventions.md" | "readme.md"
                )
        })
}

/// Run all deterministic checks against `artifacts_dir/<anchor>/`.
pub fn check_anchor(ctx: &Ctx, anchor: &str) -> Result<CheckReport> {
    let lane_id = ctx.lane_of_anchor(anchor);
    let lane = ctx.lane_cfg(&lane_id)?;
    let mut report = CheckReport {
        anchor: anchor.to_string(),
        lane_id: lane_id.clone(),
        ..Default::default()
    };

    let dir = ctx.artifacts_dir(anchor);
    if !dir.is_dir() {
        report
            .errors
            .push(format!("missing artifacts directory {}", dir.display()));
        return Ok(report);
    }

    // 1. Contract file checks
    let contract_name = lane.contract_file.as_deref().unwrap_or("");
    let mut contract_text = String::new();
    if !contract_name.is_empty() {
        let contract_path = dir.join(contract_name);
        if !contract_path.is_file() {
            report
                .errors
                .push(format!("missing {contract_name} in {}", dir.display()));
        } else {
            contract_text = std::fs::read_to_string(&contract_path)?;
            if contract_text.trim().is_empty() {
                report.errors.push(format!("{contract_name} is empty"));
            } else {
                let fm = front_matter(&contract_text);
                let status = fm.get("status").map(|s| s.trim()).unwrap_or("");
                if status.eq_ignore_ascii_case("draft") {
                    report.errors.push(format!(
                        "{contract_name} has `status: draft` — human approval required (`status: approved`) before dispatching"
                    ));
                } else if ctx.cfg.dispatch.require_approved_contract
                    && !status.eq_ignore_ascii_case("approved")
                {
                    let found = if status.is_empty() {
                        "(missing)"
                    } else {
                        status
                    };
                    report.errors.push(format!(
                        "{contract_name} must have `status: approved` (found `{found}`)"
                    ));
                } else if status.is_empty() {
                    report.warnings.push(format!(
                        "{contract_name} has no front-matter `status` field (recommended: `status: approved`)"
                    ));
                } else if status.eq_ignore_ascii_case("approved")
                    && fm
                        .get("approved_by")
                        .is_some_and(|v| v.trim().is_empty())
                {
                    report.warnings.push(format!(
                        "{contract_name} is marked approved with empty `approved_by`"
                    ));
                }
            }
        }
    }

    // 2. Load briefs
    let briefs = match load_briefs(ctx, anchor) {
        Ok(b) => b,
        Err(e) => {
            if !report.errors.iter().any(|x| x.contains("missing")) {
                report.errors.push(format!("failed to load briefs: {e}"));
            }
            return Ok(report);
        }
    };
    report.brief_count = briefs.len();
    if briefs.is_empty() {
        report
            .errors
            .push(format!("no briefs found in {}", dir.display()));
        return Ok(report);
    }

    let check_map = has_service_map_pages(ctx);
    let mut brief_texts: IndexMap<String, String> = IndexMap::new();
    let mut tickets: BTreeSet<String> = BTreeSet::new();

    // 3. Per-brief validation
    for (stem, b) in &briefs {
        let text = std::fs::read_to_string(&b.path)?;
        let fm = front_matter(&text);
        if fm.get("repo").map(|s| s.trim()).unwrap_or("").is_empty() {
            report
                .warnings
                .push(format!("{stem}: missing `repo:` in front matter"));
        }
        if !b.ticket.is_empty() {
            tickets.insert(b.ticket.clone());
        }

        // Repo resolution
        if ctx.cfg.dispatch.validate_repos {
            if !ctx.cfg.is_hosted_library(&b.repo)
                && ctx.cfg.workspace.topology != Topology::Worktrees
                && let Err(e) = ctx.find_repo(&b.repo)
            {
                report.errors.push(format!("{stem}: {e}"));
            }
            if check_map && !ctx.component_doc_path(&b.repo).is_file() {
                report.warnings.push(format!(
                    "{stem}: repo `{}` has no page in `{}/`",
                    b.repo, ctx.cfg.workspace.service_map_dir
                ));
            }
        }

        // Single-branch invariant
        if ctx.cfg.git.forbid_new_branch_in_brief
            && let Some(demand) = new_branch_demand(&text)
        {
            report.errors.push(format!(
                "{stem}: asks for a new branch or PR ({demand:?})"
            ));
        }

        // Anti-pre-clearance invariant
        if ctx.cfg.dispatch.forbid_preclear
            && let Some(m) = preclear_demand(&text)
        {
            report.errors.push(format!(
                "{stem}: pre-clears downstream verification ({m:?})"
            ));
        }

        // Dependency sanity
        for dep in &b.after {
            if dep == stem {
                report.errors.push(format!("{stem}: depends on itself"));
            } else if !briefs.contains_key(dep) {
                report.warnings.push(format!(
                    "{stem}: `after: {dep}` is not a brief in {anchor} (external dependency or typo)"
                ));
            }
        }

        brief_texts.insert(stem.clone(), text);
    }

    // 4. DAG cycle detection
    for cyc in detect_cycles(&briefs) {
        report
            .errors
            .push(format!("dependency cycle detected: {}", cyc.join(" -> ")));
    }

    // 5. Hosted library resolution check
    let st = load_state(ctx, anchor).unwrap_or_default();
    if let Err(e) = plan::resolve_exec(ctx, &briefs, &st.hosts) {
        report.warnings.push(format!("hosted library: {e}"));
    }

    // 6. Soft batch-size cap
    if let Some(cap) = ctx.cfg.dispatch.max_batch_size
        && tickets.len() > cap as usize
    {
        report.warnings.push(format!(
            "batch has {} unique ticket(s), exceeding dispatch.max_batch_size={cap}",
            tickets.len()
        ));
    }

    // 7. Opt-in requirement / scenario ID coverage
    if let Some(pat) = ctx
        .cfg
        .dispatch
        .requirement_id_pattern
        .as_deref()
        .filter(|s| !s.is_empty())
        && let Ok(re) = Regex::new(pat)
    {
        let mut expected_ids: BTreeSet<String> = BTreeSet::new();
        // Collect from contract.md (excluding Out of scope) and optional spec.md
        let contract_owned = strip_non_owned_sections(&contract_text);
        for m in re.find_iter(&contract_owned) {
            expected_ids.insert(m.as_str().to_string());
        }
        let spec_path = dir.join("spec.md");
        if let Ok(spec_text) = std::fs::read_to_string(&spec_path) {
            let spec_owned = strip_non_owned_sections(&spec_text);
            for m in re.find_iter(&spec_owned) {
                expected_ids.insert(m.as_str().to_string());
            }
        }
        if !expected_ids.is_empty() {
            let mut covered: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for (stem, text) in &brief_texts {
                let owned_part = {
                    let sec = markdown_section(text, "Scenarios owned");
                    if sec.is_empty() {
                        strip_non_owned_sections(text)
                    } else {
                        sec.to_string()
                    }
                };
                let mut in_this_brief: BTreeSet<String> = BTreeSet::new();
                for m in re.find_iter(&owned_part) {
                    in_this_brief.insert(m.as_str().to_string());
                }
                for id in in_this_brief {
                    covered.entry(id).or_default().push(stem.clone());
                }
            }
            for id in &expected_ids {
                match covered.get(id) {
                    None => report.errors.push(format!(
                        "requirement `{id}` from contract/spec is not covered by any brief"
                    )),
                    Some(owners) if owners.len() > 1 => report.warnings.push(format!(
                        "requirement `{id}` is owned by multiple briefs ({}) — fine only if deliberate",
                        owners.join(", ")
                    )),
                    _ => {}
                }
            }
        }
    }

    Ok(report)
}
