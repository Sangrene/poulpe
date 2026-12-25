//! Configuration discovery, YAML/JSON parsing, validation, profile resolution, and JSON Schema export.

pub mod schema;
pub mod template;

use anyhow::{Context, Result, bail};
use indexmap::IndexMap;
use schema::{Config, LaneConfig, LaneKind, McpServerConfig, PostStageKind};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const CONFIG_FILES: [&str; 3] = ["poulpe.yaml", "poulpe.yml", "poulpe.json"];

/// Walk upward from `start` looking for `poulpe.yaml`, `poulpe.yml`, or `poulpe.json`.
pub fn find_config(start: &Path) -> Option<(PathBuf, PathBuf)> {
    for dir in start.ancestors() {
        for name in CONFIG_FILES {
            let p = dir.join(name);
            if p.is_file() {
                return Some((dir.to_path_buf(), p));
            }
        }
    }
    None
}

/// Load a `Config` from a YAML or JSON file and validate it.
pub fn load_file(path: &Path) -> Result<Config> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("read config {}", path.display()))?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let cfg: Config = if ext == "json" {
        serde_json::from_str(&text)
            .with_context(|| format!("parse JSON config {}", path.display()))?
    } else {
        serde_yaml::from_str(&text)
            .with_context(|| format!("parse YAML config {}", path.display()))?
    };
    validate(&cfg)?;
    Ok(cfg)
}

/// Emit the canonical JSON Schema for `Config`.
pub fn json_schema() -> Result<String> {
    let schema = schemars::schema_for!(Config);
    Ok(serde_json::to_string_pretty(&schema)?)
}

/// Validate semantic invariants in a loaded `Config`.
pub fn validate(cfg: &Config) -> Result<()> {
    if cfg.version != 1 {
        bail!("unsupported config version {}: expected 1", cfg.version);
    }
    if cfg.lanes.is_empty() {
        bail!("config must define at least one lane under `lanes`");
    }
    for (id, lane) in &cfg.lanes {
        if lane.kind == LaneKind::Pool {
            if let Some(child) = &lane.child_lane {
                if !cfg.lanes.contains_key(child) {
                    bail!("pool lane `{id}` references unknown child_lane `{child}`");
                }
            } else {
                bail!("pool lane `{id}` must set `child_lane`");
            }
        }
        if let Some(p) = &lane.permissions_profile
            && !cfg.permissions.profiles.contains_key(p)
        {
            bail!("lane `{id}` references unknown permissions_profile `{p}`");
        }
        if let Some(p) = &lane.pool_permissions_profile
            && !cfg.permissions.profiles.contains_key(p)
        {
            bail!("lane `{id}` references unknown pool_permissions_profile `{p}`");
        }
        if let Some(m) = &lane.mcp_profile
            && !cfg.mcp.profiles.contains_key(m)
        {
            bail!("lane `{id}` references unknown mcp_profile `{m}`");
        }
        let stage_ids: HashSet<&str> = lane.post_stages.iter().map(|s| s.id.as_str()).collect();
        for st in &lane.post_stages {
            if st.id.is_empty() {
                bail!("lane `{id}` has a post_stage with empty `id`");
            }
            for req in &st.requires_stages {
                if !stage_ids.contains(req.as_str()) {
                    bail!(
                        "lane `{id}` post_stage `{}` requires unknown stage `{req}`",
                        st.id
                    );
                }
            }
            if st.kind == PostStageKind::WorkerSession && st.repo.is_none() {
                bail!(
                    "lane `{id}` worker_session stage `{}` must specify `repo`",
                    st.id
                );
            }
            if st.kind == PostStageKind::Command && st.command.is_empty() {
                bail!(
                    "lane `{id}` command stage `{}` must specify `command`",
                    st.id
                );
            }
        }
    }
    // Validate authoring profile references & regexes
    for (section, perm, mcp) in [
        ("map", &cfg.map.permissions_profile, &cfg.map.mcp_profile),
        (
            "refine",
            &cfg.refine.permissions_profile,
            &cfg.refine.mcp_profile,
        ),
        (
            "dispatch",
            &cfg.dispatch.permissions_profile,
            &cfg.dispatch.mcp_profile,
        ),
    ] {
        if let Some(p) = perm
            && !cfg.permissions.profiles.contains_key(p)
        {
            bail!("{section} references unknown permissions_profile `{p}`");
        }
        if let Some(m) = mcp
            && !cfg.mcp.profiles.contains_key(m)
        {
            bail!("{section} references unknown mcp_profile `{m}`");
        }
    }
    if let Some(lane_id) = &cfg.dispatch.default_lane
        && !lane_id.is_empty()
        && !cfg.lanes.contains_key(lane_id)
    {
        bail!("dispatch.default_lane references unknown lane `{lane_id}`");
    }
    if let Some(pat) = &cfg.dispatch.requirement_id_pattern
        && !pat.is_empty()
        && let Err(e) = regex::Regex::new(pat)
    {
        bail!("dispatch.requirement_id_pattern is not a valid regex `{pat}`: {e}");
    }
    // Check permission profile inheritance cycles
    for name in cfg.permissions.profiles.keys() {
        let _ = resolve_permissions(cfg, name, &[])?;
    }
    Ok(())
}

/// Resolve a named permission profile (including `extends`) and interpolate template variables.
pub fn resolve_permissions(
    cfg: &Config,
    profile_name: &str,
    vars: &[(&str, &str)],
) -> Result<(Vec<String>, Vec<String>)> {
    let mut visiting = HashSet::new();
    let mut allow = Vec::new();
    let mut deny = Vec::new();
    collect_permissions(
        cfg,
        profile_name,
        vars,
        &mut visiting,
        &mut allow,
        &mut deny,
    )?;
    Ok((allow, deny))
}

fn collect_permissions<'a>(
    cfg: &'a Config,
    name: &'a str,
    vars: &[(&str, &str)],
    visiting: &mut HashSet<&'a str>,
    allow: &mut Vec<String>,
    deny: &mut Vec<String>,
) -> Result<()> {
    if !visiting.insert(name) {
        bail!("cycle detected in permissions.profiles involving `{name}`");
    }
    let Some(prof) = cfg.permissions.profiles.get(name) else {
        bail!("unknown permissions profile `{name}`");
    };
    for parent in &prof.extends {
        collect_permissions(cfg, parent, vars, visiting, allow, deny)?;
    }
    for rule in &prof.allow {
        let filled = template::fill(rule, vars);
        if !allow.contains(&filled) {
            allow.push(filled);
        }
    }
    for rule in &prof.deny {
        let filled = template::fill(rule, vars);
        if !deny.contains(&filled) {
            deny.push(filled);
        }
    }
    visiting.remove(name);
    Ok(())
}

/// Resolve an MCP profile and interpolate template variables in args/env.
pub fn resolve_mcp(
    cfg: &Config,
    profile_name: &str,
    vars: &[(&str, &str)],
) -> Result<IndexMap<String, McpServerConfig>> {
    let Some(prof) = cfg.mcp.profiles.get(profile_name) else {
        bail!("unknown mcp profile `{profile_name}`");
    };
    let mut out = IndexMap::new();
    for (name, srv) in &prof.servers {
        out.insert(
            name.clone(),
            McpServerConfig {
                command: template::fill(&srv.command, vars),
                args: srv.args.iter().map(|a| template::fill(a, vars)).collect(),
                env: srv
                    .env
                    .iter()
                    .map(|(k, v)| (k.clone(), template::fill(v, vars)))
                    .collect(),
            },
        );
    }
    Ok(out)
}

impl Config {
    /// Effective tmux session name (`tmux.session` or `poulpe-<project>`).
    pub fn tmux_session(&self) -> String {
        if !self.tmux.session.is_empty() {
            return self.tmux.session.clone();
        }
        let slug: String = self
            .project
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        if slug.is_empty() || slug == "poulpe" {
            "poulpe".into()
        } else {
            format!("poulpe-{slug}")
        }
    }

    /// Return the default lane (first DAG lane, or first lane overall).
    pub fn default_lane(&self) -> (&str, &LaneConfig) {
        self.lanes
            .iter()
            .find(|(_, l)| l.kind == LaneKind::Dag)
            .or_else(|| self.lanes.first())
            .map(|(k, v)| (k.as_str(), v))
            .expect("validated config has at least one lane")
    }

    /// Resolve the model to use for the orchestrating master.
    /// Precedence: CLI `--model` > `lane.master_model` > `agents.master_model`.
    pub fn resolve_master_model(
        &self,
        lane_id: &str,
        cli_override: Option<&str>,
    ) -> Option<String> {
        cli_override
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| {
                self.lanes
                    .get(lane_id)
                    .and_then(|l| l.master_model.clone())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| self.agents.master_model.clone().filter(|s| !s.is_empty()))
    }

    /// Resolve the model to use for an implementation worker in `repo`.
    /// Precedence: `workspace.repos.<repo>.model` > `agents.models_by_repo.<repo>` >
    /// CLI `--worker-model` > `lane.worker_model` > `agents.worker_model`.
    pub fn resolve_worker_model(
        &self,
        lane_id: &str,
        repo: &str,
        cli_override: Option<&str>,
    ) -> Option<String> {
        self.lookup_repo_cfg(repo)
            .and_then(|r| r.model.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.lookup_repo_map(&self.agents.models_by_repo, repo)
                    .cloned()
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| cli_override.filter(|s| !s.is_empty()).map(String::from))
            .or_else(|| {
                self.lanes
                    .get(lane_id)
                    .and_then(|l| l.worker_model.clone())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| self.agents.worker_model.clone().filter(|s| !s.is_empty()))
    }

    /// Resolve the model for a `worker_session` post-stage.
    /// Precedence: `stage.model` > repo model > `agents.worker_model`.
    pub fn resolve_stage_model(
        &self,
        lane_id: &str,
        stage_model: Option<&str>,
        repo: &str,
        cli_worker_model: Option<&str>,
    ) -> Option<String> {
        stage_model
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| self.resolve_worker_model(lane_id, repo, cli_worker_model))
    }

    /// Resolve the agent name for a repo worker (before auto-detection).
    /// Precedence: `workspace.repos.<repo>.agent` > `agents.agents_by_repo.<repo>` >
    /// `state_agent` (CLI/master agent if set explicitly) > `agents.worker_agent` > `agents.default`.
    pub fn resolve_worker_agent_spec(
        &self,
        repo: &str,
        anchor_worker_agent: Option<&str>,
    ) -> String {
        self.lookup_repo_cfg(repo)
            .and_then(|r| r.agent.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.lookup_repo_map(&self.agents.agents_by_repo, repo)
                    .cloned()
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                anchor_worker_agent
                    .filter(|s| !s.is_empty())
                    .map(String::from)
            })
            .or_else(|| self.agents.worker_agent.clone().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| self.agents.default.clone())
    }

    pub fn lookup_repo_cfg(&self, repo: &str) -> Option<&schema::RepoConfig> {
        self.lookup_repo_map(&self.workspace.repos, repo)
    }

    fn lookup_repo_map<'a, T>(&self, map: &'a IndexMap<String, T>, repo: &str) -> Option<&'a T> {
        if let Some(v) = map.get(repo) {
            return Some(v);
        }
        if self.workspace.repo_name_normalization {
            if let Some(v) = map.get(&repo.replace('-', "_")) {
                return Some(v);
            }
            if let Some(v) = map.get(&repo.replace('_', "-")) {
                return Some(v);
            }
        }
        None
    }

    /// Resolve base branch for a repo (`workspace.repos.<repo>.base_branch` or `git.base_branch`).
    pub fn base_branch_for(&self, repo: &str) -> String {
        self.lookup_repo_cfg(repo)
            .and_then(|r| r.base_branch.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.git.base_branch.clone())
    }

    /// Whether `repo` is declared as a hosted shared library.
    pub fn is_hosted_library(&self, repo: &str) -> bool {
        let norm = |s: &str| {
            if self.workspace.repo_name_normalization {
                s.replace('-', "_")
            } else {
                s.to_string()
            }
        };
        let target = norm(repo);
        self.workspace
            .hosted_libraries
            .names
            .iter()
            .any(|l| norm(l) == target)
    }
}
