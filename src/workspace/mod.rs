//! Workspace context (`Ctx`), repository & worktree resolution, anchor discovery, and pure-Rust time helpers.

pub mod brief;
pub mod state;

use crate::config::schema::{Config, LaneConfig, LaneKind, Topology};
use crate::config::{find_config, load_file, template};
use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug)]
pub struct Ctx {
    /// Workspace root containing `poulpe.yaml` / `poulpe.json`.
    pub root: PathBuf,
    /// Explicit config file path if loaded from disk.
    pub config_path: Option<PathBuf>,
    pub cfg: Config,
    /// `POULPE_TMUX_SOCKET`: run tmux on an isolated server (`tmux -L`), used by tests.
    pub tmux_socket: Option<String>,
    /// `POULPE_AGENT_BIN`: override executable path for all drivers (used by stub/e2e tests).
    pub agent_bin_override: Option<String>,
    /// `POULPE_DASH_CMD`: override command run in tmux `dash` window (used by headless e2e tests).
    pub dash_cmd_override: Option<String>,
}

impl Ctx {
    /// Discover workspace root and load config from `config_override`, `POULPE_CONFIG`, `POULPE_ROOT`, or CWD ancestors.
    pub fn from_env(config_override: Option<&Path>) -> Result<Ctx> {
        let env_cfg = std::env::var_os("POULPE_CONFIG")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let cfg_arg = config_override.map(Path::to_path_buf).or(env_cfg);

        if let Some(p) = cfg_arg {
            let abs = p
                .canonicalize()
                .with_context(|| format!("config file {}", p.display()))?;
            let root = abs
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."));
            let cfg = load_file(&abs)?;
            return Ok(Ctx::new(root, Some(abs), cfg));
        }

        if let Some(r) = std::env::var_os("POULPE_ROOT").filter(|r| !r.is_empty()) {
            let root = PathBuf::from(&r)
                .canonicalize()
                .with_context(|| format!("POULPE_ROOT {}", Path::new(&r).display()))?;
            if let Some((_, cfg_path)) = find_config(&root) {
                let cfg = load_file(&cfg_path)?;
                return Ok(Ctx::new(root, Some(cfg_path), cfg));
            }
            return Ok(Ctx::new(root, None, Config::default()));
        }

        let cwd = std::env::current_dir()?;
        if let Some((root, cfg_path)) = find_config(&cwd) {
            let cfg = load_file(&cfg_path)?;
            return Ok(Ctx::new(root, Some(cfg_path), cfg));
        }

        bail!(
            "no poulpe.yaml, poulpe.yml, or poulpe.json found above {}: run `poulpe init` or set POULPE_CONFIG / POULPE_ROOT",
            cwd.display()
        )
    }

    pub fn new(root: PathBuf, config_path: Option<PathBuf>, cfg: Config) -> Ctx {
        Ctx {
            root,
            config_path,
            cfg,
            tmux_socket: std::env::var("POULPE_TMUX_SOCKET")
                .ok()
                .filter(|s| !s.is_empty()),
            agent_bin_override: std::env::var("POULPE_AGENT_BIN")
                .ok()
                .filter(|s| !s.is_empty()),
            dash_cmd_override: std::env::var("POULPE_DASH_CMD")
                .ok()
                .filter(|s| !s.is_empty()),
        }
    }

    pub fn artifacts_root(&self) -> PathBuf {
        self.resolve_rel(&self.cfg.workspace.artifacts_dir)
    }

    pub fn artifacts_dir(&self, anchor: &str) -> PathBuf {
        self.artifacts_root().join(anchor)
    }

    pub fn state_root(&self) -> PathBuf {
        self.resolve_rel(&self.cfg.workspace.state_dir)
    }

    pub fn state_dir(&self, anchor: &str) -> PathBuf {
        self.state_root().join(anchor)
    }

    pub fn service_map_dir(&self) -> PathBuf {
        self.resolve_rel(&self.cfg.workspace.service_map_dir)
    }

    pub fn stories_dir(&self) -> PathBuf {
        self.resolve_rel(&self.cfg.workspace.stories_dir)
    }

    pub fn product_docs_path(&self) -> Option<PathBuf> {
        self.cfg
            .workspace
            .product_docs
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|p| self.resolve_rel(p))
    }

    /// Resolve the service-map / component doc path for `repo`.
    pub fn component_doc_path(&self, repo: &str) -> PathBuf {
        if let Some(rc) = self.cfg.lookup_repo_cfg(repo)
            && let Some(doc) = &rc.doc
            && !doc.is_empty()
        {
            return self.resolve_rel(doc);
        }
        let dir = self.service_map_dir();
        let direct = dir.join(format!("{repo}.md"));
        if direct.is_file() || !self.cfg.workspace.repo_name_normalization {
            return direct;
        }
        for alt in [repo.replace('_', "-"), repo.replace('-', "_")] {
            let p = dir.join(format!("{alt}.md"));
            if p.is_file() {
                return p;
            }
        }
        direct
    }

    /// Discover known local repositories `(name, path)` for authoring/mapping/doctor.
    pub fn discover_repos(&self) -> Vec<(String, PathBuf)> {
        let mut found: std::collections::BTreeMap<String, PathBuf> =
            std::collections::BTreeMap::new();
        for (name, rc) in &self.cfg.workspace.repos {
            if let Some(p) = &rc.path {
                let resolved = self.resolve_rel(p);
                if resolved.is_dir() {
                    found.insert(name.clone(), resolved);
                }
            } else if let Ok(p) = self.find_repo(name) {
                found.insert(name.clone(), p);
            }
        }
        match self.cfg.workspace.topology {
            Topology::SiblingRepos => {
                let base = self.repos_dir();
                let root_canon = self.root.canonicalize().unwrap_or_else(|_| self.root.clone());
                for e in std::fs::read_dir(&base).into_iter().flatten().flatten() {
                    let p = e.path();
                    if !p.is_dir() || !p.join(".git").exists() {
                        continue;
                    }
                    let p_canon = p.canonicalize().unwrap_or_else(|_| p.clone());
                    if p_canon == root_canon {
                        continue;
                    }
                    let name = e.file_name().to_string_lossy().into_owned();
                    let already = found.keys().any(|k| {
                        k == &name
                            || (self.cfg.workspace.repo_name_normalization
                                && k.replace('-', "_") == name.replace('-', "_"))
                    });
                    if !already {
                        found.insert(name, p);
                    }
                }
            }
            Topology::Worktrees => {
                if found.is_empty() {
                    found.insert(self.cfg.project.clone(), self.root.clone());
                }
            }
            Topology::ExplicitMap => {}
        }
        found.into_iter().collect()
    }

    pub fn repos_dir(&self) -> PathBuf {
        self.resolve_rel(&self.cfg.workspace.repos_dir)
    }

    pub fn worktrees_root(&self) -> PathBuf {
        match &self.cfg.workspace.worktrees_dir {
            Some(d) if !d.is_empty() => self.resolve_rel(d),
            _ => self.state_root().join("worktrees"),
        }
    }

    pub fn pool_runs_dir(&self, lane: &LaneConfig) -> PathBuf {
        let dir = lane.runs_dir.as_deref().unwrap_or("runs");
        self.resolve_rel(dir)
    }

    pub fn resolve_rel(&self, rel: &str) -> PathBuf {
        let p = Path::new(rel);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.root.join(p)
        }
    }

    /// Resolve the local checkout directory of a repository (does not create worktrees).
    pub fn find_repo(&self, name: &str) -> Result<PathBuf> {
        // Explicit path override always wins
        if let Some(rc) = self.cfg.lookup_repo_cfg(name)
            && let Some(p) = &rc.path
        {
            let resolved = self.resolve_rel(p);
            if resolved.is_dir() {
                return Ok(resolved);
            }
            bail!(
                "configured repo `{name}` path not found: {}",
                resolved.display()
            );
        }

        match self.cfg.workspace.topology {
            Topology::Worktrees => Ok(self.root.clone()),
            Topology::ExplicitMap => {
                bail!("repo `{name}` is not configured under workspace.repos")
            }
            Topology::SiblingRepos => {
                let base = self.repos_dir();
                let mut candidates = vec![name.to_string()];
                if self.cfg.workspace.repo_name_normalization {
                    candidates.push(name.replace('_', "-"));
                    candidates.push(name.replace('-', "_"));
                }
                for cand in candidates {
                    let p = base.join(&cand);
                    if p.is_dir() {
                        return Ok(p);
                    }
                }
                bail!("repo `{name}` not found under {}", base.display())
            }
        }
    }

    /// Resolve working directory for a worker of `(anchor, repo)`.
    /// In `Worktrees` topology, creates/reuses an isolated git worktree so workers never collide.
    pub fn worker_dir(&self, anchor: &str, repo: &str, branch_hint: Option<&str>) -> Result<PathBuf> {
        if self.cfg.workspace.topology != Topology::Worktrees {
            return self.find_repo(repo);
        }
        // If explicitly mapped to another directory, use that directly.
        if let Some(rc) = self.cfg.lookup_repo_cfg(repo)
            && rc.path.is_some()
        {
            return self.find_repo(repo);
        }
        let wt_path = self.worktrees_root().join(anchor).join(repo);
        if wt_path.is_dir() {
            return Ok(wt_path);
        }
        if let Some(parent) = wt_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let base = format!(
            "{}/{}",
            self.cfg.git.remote,
            self.cfg.base_branch_for(repo)
        );
        // Prefer remote base branch if it exists, else HEAD.
        let start_ref = if git_ok(&self.root, &["rev-parse", "--verify", &base]) {
            base
        } else {
            "HEAD".to_string()
        };
        let wt_str = wt_path.to_string_lossy().to_string();
        let mut args = vec!["worktree", "add", "--detach", &wt_str, &start_ref];
        if let Some(b) = branch_hint
            && !b.is_empty()
            && git_ok(&self.root, &["rev-parse", "--verify", b])
        {
            args = vec!["worktree", "add", &wt_str, b];
        }
        let out = Command::new("git")
            .args(&args)
            .current_dir(&self.root)
            .output()
            .context("git worktree add")?;
        if !out.status.success() {
            bail!(
                "git worktree add failed for {repo}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(wt_path)
    }

    /// Path of a hosted shared library inside its host service repo.
    pub fn lib_path(&self, host: &str, lib: &str) -> Result<PathBuf> {
        let host_dir = self.find_repo(host)?;
        let host_s = host_dir.to_string_lossy().to_string();
        let tpl = &self.cfg.workspace.hosted_libraries.path_template;
        let mut candidates = vec![lib.to_string()];
        if self.cfg.workspace.repo_name_normalization {
            candidates.push(lib.replace('_', "-"));
            candidates.push(lib.replace('-', "_"));
        }
        for cand in &candidates {
            let p = PathBuf::from(template::fill(
                tpl,
                &[("host_dir", &host_s), ("lib", cand)],
            ));
            if p.is_dir() {
                return Ok(p);
            }
        }
        Ok(PathBuf::from(template::fill(
            tpl,
            &[("host_dir", &host_s), ("lib", lib)],
        )))
    }

    /// Shell prefix invoking this binary with the same workspace root, config, and tmux socket.
    pub fn self_cmd(&self) -> String {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("poulpe"));
        let mut parts = vec![format!(
            "POULPE_ROOT={}",
            sh_quote(&self.root.to_string_lossy())
        )];
        if let Some(cfg) = &self.config_path {
            parts.push(format!("POULPE_CONFIG={}", sh_quote(&cfg.to_string_lossy())));
        }
        if let Some(s) = &self.tmux_socket {
            parts.push(format!("POULPE_TMUX_SOCKET={}", sh_quote(s)));
        }
        if let Some(b) = &self.agent_bin_override {
            parts.push(format!("POULPE_AGENT_BIN={}", sh_quote(b)));
        }
        parts.push(sh_quote(&exe.to_string_lossy()));
        parts.join(" ")
    }

    /// Determine which lane an anchor belongs to.
    pub fn lane_of_anchor(&self, anchor: &str) -> String {
        if let Ok(st) = state::load_state_raw(self, anchor)
            && !st.lane.is_empty()
            && self.cfg.lanes.contains_key(&st.lane)
        {
            return st.lane;
        }
        // Check pool runs directories
        for (id, lane) in &self.cfg.lanes {
            if lane.kind == LaneKind::Pool
                && self
                    .pool_runs_dir(lane)
                    .join(anchor)
                    .join(&lane.manifest_file)
                    .exists()
            {
                return id.clone();
            }
        }
        // Check staged lane gate files
        for (id, lane) in &self.cfg.lanes {
            if lane.kind == LaneKind::Staged
                && let Some(gf) = &lane.gate_file
                && self.artifacts_dir(anchor).join(gf).exists()
            {
                return id.clone();
            }
        }
        self.cfg.default_lane().0.to_string()
    }

    pub fn lane_cfg(&self, lane_id: &str) -> Result<&LaneConfig> {
        self.cfg
            .lanes
            .get(lane_id)
            .with_context(|| format!("unknown lane `{lane_id}`"))
    }

    /// Every anchor belonging to `lane_id`, sorted.
    pub fn anchors_for_lane(&self, lane_id: &str) -> Vec<String> {
        let Some(lane) = self.cfg.lanes.get(lane_id) else {
            return Vec::new();
        };
        if lane.kind == LaneKind::Pool {
            let mut out: Vec<String> = read_dir_names(&self.pool_runs_dir(lane))
                .into_iter()
                .filter(|r| {
                    self.pool_runs_dir(lane)
                        .join(r)
                        .join(&lane.manifest_file)
                        .exists()
                })
                .collect();
            out.sort();
            return out;
        }

        let mut candidates = BTreeSet::new();
        for name in read_dir_names(&self.artifacts_root()) {
            let d = self.artifacts_dir(&name);
            let has_contract = lane
                .contract_file
                .as_deref()
                .filter(|s| !s.is_empty())
                .is_some_and(|f| d.join(f).exists());
            let has_gate = lane
                .gate_file
                .as_deref()
                .filter(|s| !s.is_empty())
                .is_some_and(|f| d.join(f).exists());
            let has_any_brief = lane
                .contract_file
                .as_deref()
                .unwrap_or("")
                .is_empty()
                && brief::has_brief_files(&d, lane);
            if has_contract || has_gate || has_any_brief {
                candidates.insert(name);
            }
        }
        for name in read_dir_names(&self.state_root()) {
            if state::has_state(self, &name) {
                candidates.insert(name);
            }
        }
        candidates
            .into_iter()
            .filter(|a| self.lane_of_anchor(a) == lane_id)
            .collect()
    }

    /// Read an environment variable, falling back to an optional `.env` file relative to workspace root.
    pub fn read_secret(&self, env_key: &str, env_file: Option<&str>) -> Option<String> {
        if let Ok(v) = std::env::var(env_key)
            && !v.trim().is_empty()
        {
            return Some(v.trim().to_string());
        }
        let file = env_file?;
        let text = std::fs::read_to_string(self.resolve_rel(file)).ok()?;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=')
                && k.trim() == env_key
            {
                let v = v.trim().trim_matches('"').trim_matches('\'');
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        }
        None
    }
}

fn read_dir_names(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

fn git_ok(dir: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .is_ok_and(|o| o.status.success())
}

pub fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\"'\"'"))
    }
}

// --------------------------------------------------------------------------- time (jiff, zero OS frameworks)

pub fn now_ts() -> i64 {
    jiff::Timestamp::now().as_second()
}

pub fn now_local(fmt: &str) -> String {
    jiff::ZonedDateTime::now().strftime(fmt).to_string()
}

pub fn local_fmt(ts: i64, fmt: &str) -> Option<String> {
    let t = jiff::Timestamp::from_second(ts).ok()?;
    Some(
        t.to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime(fmt)
            .to_string(),
    )
}

pub fn parse_rfc3339(s: &str) -> Option<i64> {
    s.parse::<jiff::Timestamp>().ok().map(|t| t.as_second())
}

pub fn now_iso() -> String {
    now_local("%Y-%m-%dT%H:%M:%S")
}

pub fn age(iso: &str, now: i64) -> i64 {
    jiff::civil::DateTime::strptime("%Y-%m-%dT%H:%M:%S", iso)
        .ok()
        .and_then(|d| d.to_zoned_datetime(jiff::tz::TimeZone::system()).ok())
        .map(|z| now - z.timestamp().as_second())
        .unwrap_or(0)
}

pub fn fmt_age(s: i64) -> String {
    if s < 90 {
        format!("{s}s")
    } else if s < 5400 {
        format!("{}m", s / 60)
    } else {
        format!("{}h", s / 3600)
    }
}
