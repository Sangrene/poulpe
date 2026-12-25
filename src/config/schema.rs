//! Complete YAML/JSON configuration schema for Poulpe.
//!
//! Every workflow aspect—lanes, post-stages, agent & model selection (including per-repo models),
//! workspace topology, git policy, permissions, MCP servers, prompts, forge, tracker, docs sync,
//! and retro analytics—is declaratively configurable with sensible defaults.

use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Config {
    /// Schema version (currently 1).
    pub version: u32,
    /// Project name (used for default tmux session naming and display).
    pub project: String,
    pub tmux: TmuxConfig,
    pub workspace: WorkspaceConfig,
    pub agents: AgentsConfig,
    pub git: GitConfig,
    pub forge: ForgeConfig,
    pub tracker: TrackerConfig,
    pub docs_sync: DocsSyncConfig,
    pub permissions: PermissionsConfig,
    pub mcp: McpConfig,
    pub prompts: PromptsConfig,
    pub map: MapConfig,
    pub refine: RefineConfig,
    pub dispatch: DispatchConfig,
    pub lanes: IndexMap<String, LaneConfig>,
    pub retro: RetroConfig,
}

impl Default for Config {
    fn default() -> Self {
        let mut lanes = IndexMap::new();
        lanes.insert("feature".into(), LaneConfig::default_dag());
        Self {
            version: 1,
            project: "poulpe".into(),
            tmux: TmuxConfig::default(),
            workspace: WorkspaceConfig::default(),
            agents: AgentsConfig::default(),
            git: GitConfig::default(),
            forge: ForgeConfig::default(),
            tracker: TrackerConfig::default(),
            docs_sync: DocsSyncConfig::default(),
            permissions: PermissionsConfig::default(),
            mcp: McpConfig::default(),
            prompts: PromptsConfig::default(),
            map: MapConfig::default(),
            refine: RefineConfig::default(),
            dispatch: DispatchConfig::default(),
            lanes,
            retro: RetroConfig::default(),
        }
    }
}

// --------------------------------------------------------------------------- tmux

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct TmuxConfig {
    /// tmux session name. Empty defaults to `poulpe-<project>`.
    pub session: String,
    /// Seconds of "working" without hook or pane activity before flagging STALE.
    pub stale_seconds: i64,
}

impl Default for TmuxConfig {
    fn default() -> Self {
        Self {
            session: String::new(),
            stale_seconds: 600,
        }
    }
}

// --------------------------------------------------------------------------- workspace

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Topology {
    #[default]
    SiblingRepos,
    ExplicitMap,
    Worktrees,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct RepoConfig {
    /// Path to the repository (absolute or relative to workspace root).
    pub path: Option<String>,
    /// Short human description of what this repo/component owns.
    pub description: Option<String>,
    /// Optional explicit path to this component's service-map / architecture doc.
    pub doc: Option<String>,
    /// Override base branch for this repo.
    pub base_branch: Option<String>,
    /// Override coding agent for this repo's worker.
    pub agent: Option<String>,
    /// Override LLM model for this repo's implementation worker.
    pub model: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct HostedLibrariesConfig {
    /// Library names that have no standalone checkout and run inside a host service.
    pub names: Vec<String>,
    /// Path template inside the host repo (`{host_dir}`, `{lib}`).
    pub path_template: String,
}

impl Default for HostedLibrariesConfig {
    fn default() -> Self {
        Self {
            names: Vec::new(),
            path_template: "{host_dir}/.venv/src/{lib}".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct WorkspaceConfig {
    pub topology: Topology,
    /// Directory containing sibling repos (relative to workspace root, default `..`).
    pub repos_dir: String,
    /// Directory containing per-anchor artifacts/briefs (relative to workspace root).
    pub artifacts_dir: String,
    /// Directory containing local runtime state, receipts, and live hooks (default `.poulpe`).
    pub state_dir: String,
    /// Directory holding component/service map docs (`index.md` + `<repo>.md`, default `service-map`).
    pub service_map_dir: String,
    /// Directory holding refined feature specs/stories (default `stories`).
    pub stories_dir: String,
    /// Optional path (file or directory) to product documentation/wiki read during refine/dispatch.
    pub product_docs: Option<String>,
    /// Directory where git worktrees are created in `worktrees` topology.
    pub worktrees_dir: Option<String>,
    /// Match both `foo-bar` and `foo_bar` when resolving sibling repos.
    pub repo_name_normalization: bool,
    /// Explicit repo settings (paths, per-repo base branch, per-repo agent/model).
    pub repos: IndexMap<String, RepoConfig>,
    /// Shared libraries executed inside host service checkouts.
    pub hosted_libraries: HostedLibrariesConfig,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            topology: Topology::SiblingRepos,
            repos_dir: "..".into(),
            artifacts_dir: "briefs".into(),
            state_dir: ".poulpe".into(),
            service_map_dir: "service-map".into(),
            stories_dir: "stories".into(),
            product_docs: None,
            worktrees_dir: None,
            repo_name_normalization: true,
            repos: IndexMap::new(),
            hosted_libraries: HostedLibrariesConfig::default(),
        }
    }
}

// --------------------------------------------------------------------------- agents & model selection

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct AgentsConfig {
    /// Default agent for orchestrating master (`auto`, `claude`, `antigravity`, `codex`, `copilot`, or custom id).
    pub default: String,
    /// Optional separate default agent for implementation workers (defaults to `default`).
    pub worker_agent: Option<String>,
    /// Per-repo agent overrides (`repo_name -> agent_id`).
    pub agents_by_repo: IndexMap<String, String>,
    /// Default model for orchestrating master sessions (passed via agent's `--model` flag).
    pub master_model: Option<String>,
    /// Default model for implementation worker sessions.
    pub worker_model: Option<String>,
    /// Per-repo implementation model overrides (`repo_name -> model_name`).
    pub models_by_repo: IndexMap<String, String>,
    /// Preference order when `default: auto`.
    pub detect_order: Vec<String>,
    /// Per-driver overrides or custom agent definitions.
    pub drivers: IndexMap<String, AgentDriverConfig>,
}

impl Default for AgentsConfig {
    fn default() -> Self {
        Self {
            default: "auto".into(),
            worker_agent: None,
            agents_by_repo: IndexMap::new(),
            master_model: None,
            worker_model: None,
            models_by_repo: IndexMap::new(),
            detect_order: vec![
                "claude".into(),
                "antigravity".into(),
                "codex".into(),
                "copilot".into(),
            ],
            drivers: IndexMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct AgentDriverConfig {
    /// Custom binary path or executable name.
    pub binary: Option<String>,
    /// Extra CLI arguments appended on launch.
    pub extra_args: Vec<String>,
    /// Whether to check `~/.claude.json` trust dialog before first session (Claude driver).
    pub trust_check: Option<bool>,
    /// Custom launch command template (`{bin}`, `{model_flag}`, `{add_dirs}`, `{settings}`, `{mcp}`, `{seed_file}`, `{prompt}`).
    pub launch_template: Option<String>,
    /// Custom resume command template (`{bin}`, `{session_id}`, `{model_flag}`, `{add_dirs}`, `{settings}`, `{mcp}`).
    pub resume_template: Option<String>,
    /// Custom model CLI flag template (default `--model {model}`).
    pub model_flag: Option<String>,
    /// Custom add-dir CLI flag template (default `--add-dir {dir}`).
    pub add_dir_flag: Option<String>,
    /// Optional regexes matched against tmux pane text to detect `NEEDS INPUT` when native hooks are absent.
    pub input_prompt_patterns: Vec<String>,
}

// --------------------------------------------------------------------------- git

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct GitConfig {
    pub base_branch: String,
    pub remote: String,
    pub one_branch_per_repo: bool,
    pub forbid_new_branch_in_brief: bool,
    pub branch_templates: IndexMap<String, String>,
    pub slug_max_len: usize,
    pub title_separator: String,
}

impl Default for GitConfig {
    fn default() -> Self {
        let mut branch_templates = IndexMap::new();
        branch_templates.insert("default".into(), "feature/{ticket}-{slug}".into());
        branch_templates.insert("bug".into(), "fix/{ticket}-{slug}".into());
        Self {
            base_branch: "main".into(),
            remote: "origin".into(),
            one_branch_per_repo: true,
            forbid_new_branch_in_brief: true,
            branch_templates,
            slug_max_len: 40,
            title_separator: " — ".into(),
        }
    }
}

// --------------------------------------------------------------------------- forge

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ForgeType {
    #[default]
    None,
    Github,
    Gitlab,
    Command,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct PrSyncConfig {
    pub enabled: bool,
    pub start_marker: String,
    pub end_marker: String,
    pub item_marker: String,
}

impl Default for PrSyncConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            start_marker: "<!-- poulpe-briefs:start -->".into(),
            end_marker: "<!-- poulpe-briefs:end -->".into(),
            item_marker: "<!-- brief:{stem} -->".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ForgeConfig {
    #[serde(rename = "type")]
    pub kind: ForgeType,
    pub refresh_seconds: u64,
    pub pr_sync: PrSyncConfig,
    /// For `type: command`: command template returning JSON PR view (`{url}` or `{branch}`, `{repo_dir}`).
    pub view_cmd: Vec<String>,
    /// For `type: command`: command template updating PR body from stdin (`{url}`).
    pub edit_body_cmd: Vec<String>,
    /// For `type: command`: command template returning current user login.
    pub me_cmd: Vec<String>,
}

impl Default for ForgeConfig {
    fn default() -> Self {
        Self {
            kind: ForgeType::None,
            refresh_seconds: 60,
            pr_sync: PrSyncConfig::default(),
            view_cmd: Vec::new(),
            edit_body_cmd: Vec::new(),
            me_cmd: Vec::new(),
        }
    }
}

// --------------------------------------------------------------------------- tracker

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrackerType {
    #[default]
    None,
    Jira,
    GithubIssues,
    Linear,
    Command,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DashboardStatusRules {
    pub done_statuses: Vec<String>,
    pub reopened_statuses: Vec<String>,
    pub external_statuses: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct AutoTransitionConfig {
    /// Front-matter file inside artifacts_dir/<anchor>/ checked for opt-in (e.g. `investigation.md`).
    pub opt_in_file: String,
    pub opt_in_key: String,
    pub opt_in_value: String,
    /// Ticket must already be at or past this status before auto-transitions fire.
    pub min_status: String,
    /// Optional external command to run transition (`{key}`, `{target}`); if empty, uses native tracker API.
    pub command: Vec<String>,
    /// Target status when a worker reports a PR opened.
    pub on_pr_opened: Option<String>,
    /// Target status when all PRs are merged.
    pub on_all_merged: Option<String>,
    /// Timeout in seconds for transition command.
    pub timeout_seconds: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct TrackerConfig {
    #[serde(rename = "type")]
    pub kind: TrackerType,
    /// Base URL directly or via `base_url_env`.
    pub base_url: Option<String>,
    pub base_url_env: String,
    pub token_env: String,
    /// Optional `.env` file path (relative to workspace root) to fall back to.
    pub env_file: Option<String>,
    /// Regex validating issue keys (e.g. `^[A-Z][A-Z0-9]+-\d+$`).
    pub key_pattern: Option<String>,
    pub refresh_seconds: u64,
    /// Ordered workflow statuses for forward-only transition checks.
    pub status_flow: Vec<String>,
    pub dashboard_status_rules: DashboardStatusRules,
    pub auto_transition: Option<AutoTransitionConfig>,
    /// For `type: command`: command template returning JSON map `key -> {status, category, summary, assignee, issue_type}`.
    pub fetch_cmd: Vec<String>,
    /// For `type: command`: command returning current user display name.
    pub me_cmd: Vec<String>,
}

impl Default for TrackerConfig {
    fn default() -> Self {
        Self {
            kind: TrackerType::None,
            base_url: None,
            base_url_env: "JIRA_BASE_URL".into(),
            token_env: "JIRA_BEARER_TOKEN".into(),
            env_file: None,
            key_pattern: None,
            refresh_seconds: 60,
            status_flow: Vec::new(),
            dashboard_status_rules: DashboardStatusRules::default(),
            auto_transition: None,
            fetch_cmd: Vec::new(),
            me_cmd: Vec::new(),
        }
    }
}

// --------------------------------------------------------------------------- docs_sync

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DocsSyncType {
    #[default]
    None,
    GitLog,
    Command,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DocsSyncConfig {
    #[serde(rename = "type")]
    pub kind: DocsSyncType,
    pub repo_dir: String,
    pub log_file: String,
    pub auto_pull_on_start: bool,
    pub entry_regex: String,
    pub stories_dir: Option<String>,
    pub block_until_synced: bool,
    /// For `type: command`: custom sync check command (`{anchor}`, `{tickets}`).
    pub check_cmd: Vec<String>,
}

impl Default for DocsSyncConfig {
    fn default() -> Self {
        Self {
            kind: DocsSyncType::None,
            repo_dir: "wiki".into(),
            log_file: "wiki/log.md".into(),
            auto_pull_on_start: false,
            entry_regex: r"^## \[(\d{4}-\d{2}-\d{2})\]".into(),
            stories_dir: None,
            block_until_synced: false,
            check_cmd: Vec::new(),
        }
    }
}

// --------------------------------------------------------------------------- permissions & mcp

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct PermissionsConfig {
    pub profiles: IndexMap<String, PermissionProfile>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct PermissionProfile {
    /// Other profile names to inherit rules from.
    pub extends: Vec<String>,
    /// Tool/command allow rules (supports `{anchor}`, `{run}`, `{root}`, `{artifacts_dir}`).
    pub allow: Vec<String>,
    /// Tool/command deny rules.
    pub deny: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct McpConfig {
    pub profiles: IndexMap<String, McpProfile>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct McpProfile {
    pub servers: IndexMap<String, McpServerConfig>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct McpServerConfig {
    pub command: String,
    pub args: Vec<String>,
    pub env: IndexMap<String, String>,
}

// --------------------------------------------------------------------------- prompts

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct PromptsConfig {
    pub worker_rules: Option<String>,
    pub worker_rules_file: Option<String>,
    pub brief_first: Option<String>,
    pub brief_first_file: Option<String>,
    pub brief_continue: Option<String>,
    pub brief_continue_file: Option<String>,
    pub brief_library: Option<String>,
    pub brief_library_file: Option<String>,
}

// --------------------------------------------------------------------------- authoring (map, refine, dispatch)

/// Configuration for `poulpe map` (component / service-map discovery & refresh).
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct MapConfig {
    /// Override coding agent for `poulpe map` (defaults to `agents.default`).
    pub agent: Option<String>,
    /// Override LLM model for `poulpe map` (defaults to `agents.master_model`).
    pub model: Option<String>,
    /// Skill name invoked by `poulpe map` (default `poulpe-map`). Set to a custom skill name to override.
    pub skill: Option<String>,
    /// Full custom prompt template overriding the built-in map prompt.
    pub prompt: Option<String>,
    /// Path to a custom prompt file (relative to workspace root) overriding the built-in map prompt.
    pub prompt_file: Option<String>,
    /// Extra instructions appended to the prompt (extend the default skill without forking it).
    pub extra_instructions: Option<String>,
    /// Path to a file whose contents are appended to the prompt.
    pub extra_instructions_file: Option<String>,
    /// Extra workspace files or directories the agent should consult.
    pub context_files: Vec<String>,
    /// Named permission profile from `permissions.profiles`.
    pub permissions_profile: Option<String>,
    /// Named MCP profile from `mcp.profiles`.
    pub mcp_profile: Option<String>,
    /// Commits behind HEAD before `poulpe doctor` flags a service-map page as stale (`0` disables).
    pub stale_commits: u32,
}

impl Default for MapConfig {
    fn default() -> Self {
        Self {
            agent: None,
            model: None,
            skill: None,
            prompt: None,
            prompt_file: None,
            extra_instructions: None,
            extra_instructions_file: None,
            context_files: Vec::new(),
            permissions_profile: None,
            mcp_profile: None,
            stale_commits: 25,
        }
    }
}

/// Configuration for `poulpe refine` (optional feature discussion & specification stage).
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct RefineConfig {
    /// Enable the optional refine stage (`false` for smaller teams that dispatch directly).
    pub enabled: bool,
    /// Override coding agent for `poulpe refine` (defaults to `agents.default`).
    pub agent: Option<String>,
    /// Override LLM model for `poulpe refine` (defaults to `agents.master_model`).
    pub model: Option<String>,
    /// Skill name invoked by `poulpe refine` (default `poulpe-refine`). Set e.g. `po-refine` to override.
    pub skill: Option<String>,
    /// Full custom prompt template overriding the built-in refine prompt.
    pub prompt: Option<String>,
    /// Path to a custom prompt file (relative to workspace root) overriding the built-in refine prompt.
    pub prompt_file: Option<String>,
    /// Extra instructions appended to the prompt (extend the default skill without forking it).
    pub extra_instructions: Option<String>,
    /// Path to a file whose contents are appended to the prompt.
    pub extra_instructions_file: Option<String>,
    /// Extra workspace files or directories the agent should consult.
    pub context_files: Vec<String>,
    /// Named permission profile from `permissions.profiles`.
    pub permissions_profile: Option<String>,
    /// Named MCP profile from `mcp.profiles`.
    pub mcp_profile: Option<String>,
}

impl Default for RefineConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            agent: None,
            model: None,
            skill: None,
            prompt: None,
            prompt_file: None,
            extra_instructions: None,
            extra_instructions_file: None,
            context_files: Vec::new(),
            permissions_profile: None,
            mcp_profile: None,
        }
    }
}

/// Configuration for `poulpe dispatch` and `poulpe check` (contract + per-repo brief authoring & validation).
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DispatchConfig {
    /// Override coding agent for `poulpe dispatch` (defaults to `agents.default`).
    pub agent: Option<String>,
    /// Override LLM model for `poulpe dispatch` (defaults to `agents.master_model`).
    pub model: Option<String>,
    /// Skill name invoked by `poulpe dispatch` (default `poulpe-dispatch`). Set e.g. `dispatch` to override.
    pub skill: Option<String>,
    /// Full custom prompt template overriding the built-in dispatch prompt.
    pub prompt: Option<String>,
    /// Path to a custom prompt file (relative to workspace root) overriding the built-in dispatch prompt.
    pub prompt_file: Option<String>,
    /// Extra instructions appended to the prompt (extend the default skill without forking it).
    pub extra_instructions: Option<String>,
    /// Path to a file whose contents are appended to the prompt.
    pub extra_instructions_file: Option<String>,
    /// Extra workspace files or directories the agent should consult.
    pub context_files: Vec<String>,
    /// Named permission profile from `permissions.profiles`.
    pub permissions_profile: Option<String>,
    /// Named MCP profile from `mcp.profiles`.
    pub mcp_profile: Option<String>,
    /// Default target lane for dispatched anchors (defaults to config's default DAG lane).
    pub default_lane: Option<String>,
    /// When `true`, `poulpe check` and `poulpe send` require `contract.md` front matter to have `status: approved`.
    /// When `false` (default), explicit `status: draft` is still blocked, while missing `status:` stays allowed.
    pub require_approved_contract: bool,
    /// Reject briefs that attempt to pre-clear downstream verification/review agents (default `true`).
    pub forbid_preclear: bool,
    /// Validate that every brief's `repo:` resolves in the workspace (default `true`).
    pub validate_repos: bool,
    /// Optional soft cap on unique tickets per dispatch batch (surfaced as a warning when exceeded).
    pub max_batch_size: Option<u32>,
    /// Optional regex for requirement/scenario IDs (e.g. `(?:US|REQ|AC)-\d+(?:/S\d+)?`).
    /// When set, `poulpe check` verifies every ID in `contract.md` is owned by at least one brief.
    pub requirement_id_pattern: Option<String>,
}

impl Default for DispatchConfig {
    fn default() -> Self {
        Self {
            agent: None,
            model: None,
            skill: None,
            prompt: None,
            prompt_file: None,
            extra_instructions: None,
            extra_instructions_file: None,
            context_files: Vec::new(),
            permissions_profile: None,
            mcp_profile: None,
            default_lane: None,
            require_approved_contract: false,
            forbid_preclear: true,
            validate_repos: true,
            max_batch_size: None,
            requirement_id_pattern: None,
        }
    }
}

// --------------------------------------------------------------------------- lanes & post_stages

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LaneKind {
    #[default]
    Dag,
    Staged,
    Pool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct LaneConfig {
    pub label: String,
    pub kind: LaneKind,
    /// Optional single-character TUI shortcut to start a run in this lane.
    pub shortcut: Option<char>,
    /// Override agent for this lane's master.
    pub agent: Option<String>,
    /// Override model for this lane's orchestrating master.
    pub master_model: Option<String>,
    /// Override default model for this lane's implementation workers.
    pub worker_model: Option<String>,
    /// Seed prompt template for this lane's master.
    pub master_prompt: Option<String>,
    pub master_prompt_file: Option<String>,
    /// Seed prompt when started as a child session of a `pool` lane.
    pub pool_mode_prompt: Option<String>,
    pub pool_mode_prompt_file: Option<String>,
    /// Receipt stem filed when running in pool mode (default `investigation`).
    pub pool_receipt_stem: String,
    /// Contract filename inside `artifacts_dir/<anchor>/` (default `contract.md`; set empty to make optional).
    pub contract_file: Option<String>,
    /// Gate artifact filename for `staged` lanes (e.g. `investigation.md`).
    pub gate_file: Option<String>,
    /// If tracker is enabled, restrict starting this lane to these issue types.
    pub allowed_tracker_types: Vec<String>,
    /// Named permission profile for normal master sessions.
    pub permissions_profile: Option<String>,
    /// Named permission profile when running in pool mode.
    pub pool_permissions_profile: Option<String>,
    /// Named MCP profile attached to normal master sessions.
    pub mcp_profile: Option<String>,
    /// Gate verdicts that mark a staged anchor as closed without implementation.
    pub closed_verdicts: Vec<String>,
    /// Gate verdicts that mark a staged anchor as waiting on external input.
    pub waiting_verdicts: Vec<String>,
    /// Gate verdicts that advance to implementation.
    pub actionable_verdicts: Vec<String>,
    /// Ordered TUI table columns (empty uses sensible defaults per kind).
    pub tui_columns: Vec<String>,
    /// Ordered stages executed after DAG briefs finish.
    pub post_stages: Vec<PostStageConfig>,

    // --- pool lane fields ---
    /// Strftime run ID prefix for pool lanes (e.g. `TRIAGE-%Y%m%d`).
    pub run_prefix: Option<String>,
    /// Directory storing pool manifests and reports (e.g. `triage`).
    pub runs_dir: Option<String>,
    /// Manifest filename inside `<runs_dir>/<run>/` (default `tickets.json`).
    pub manifest_file: String,
    /// Report filename inside `<runs_dir>/<run>/` (default `report.md`).
    pub report_file: String,
    /// Target lane spawned for each queued pool item.
    pub child_lane: Option<String>,
    /// Default concurrent pool sessions.
    pub default_parallel: u32,
    /// Default query string written into new pool runs.
    pub default_query: Option<String>,
    /// Optional secondary query for waiting items to revisit.
    pub waiting_query: Option<String>,
}

impl Default for LaneConfig {
    fn default() -> Self {
        Self::default_dag()
    }
}

impl LaneConfig {
    pub fn default_dag() -> Self {
        Self {
            label: "Features".into(),
            kind: LaneKind::Dag,
            shortcut: Some('s'),
            agent: None,
            master_model: None,
            worker_model: None,
            master_prompt: Some(
                "Invoke the poulpe-orchestrate skill for anchor {anchor} and follow it.".into(),
            ),
            master_prompt_file: None,
            pool_mode_prompt: None,
            pool_mode_prompt_file: None,
            pool_receipt_stem: "investigation".into(),
            contract_file: Some("contract.md".into()),
            gate_file: None,
            allowed_tracker_types: Vec::new(),
            permissions_profile: None,
            pool_permissions_profile: None,
            mcp_profile: None,
            closed_verdicts: Vec::new(),
            waiting_verdicts: Vec::new(),
            actionable_verdicts: Vec::new(),
            tui_columns: Vec::new(),
            post_stages: Vec::new(),
            run_prefix: None,
            runs_dir: None,
            manifest_file: "tickets.json".into(),
            report_file: "report.md".into(),
            child_lane: None,
            default_parallel: 3,
            default_query: None,
            waiting_query: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PostStageKind {
    #[default]
    MergeWait,
    WorkerSession,
    Retro,
    Command,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct FrontMatterCondition {
    /// Filename under `artifacts_dir/<anchor>/`.
    pub file: String,
    pub front_matter_key: String,
    pub equals: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct PostStageConfig {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: PostStageKind,
    /// Stage IDs that must complete (or be skipped) before this stage runs.
    pub requires_stages: Vec<String>,
    /// Skip this stage when the front-matter condition holds.
    pub skip_if: Option<FrontMatterCondition>,
    /// For `merge_wait`: polling interval in seconds.
    pub poll_seconds: u64,
    /// For `merge_wait`: default timeout in seconds.
    pub timeout_seconds: u64,
    /// For `worker_session`: repo name to launch in.
    pub repo: Option<String>,
    /// For `worker_session`: receipt stem (defaults to `id`).
    pub receipt_stem: Option<String>,
    /// For `worker_session`: label shown when session is idle at a human gate.
    pub idle_label: Option<String>,
    /// For `worker_session`: inline prompt or prompt file path.
    pub prompt: Option<String>,
    pub prompt_file: Option<String>,
    /// For `worker_session`: override agent & model.
    pub agent: Option<String>,
    pub model: Option<String>,
    pub permissions_profile: Option<String>,
    pub mcp_profile: Option<String>,
    /// For `command`: shell command & args (supports `{anchor}`, `{root}`, `{artifacts_dir}`).
    pub command: Vec<String>,
    pub cwd: Option<String>,
}

impl Default for PostStageConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            kind: PostStageKind::MergeWait,
            requires_stages: Vec::new(),
            skip_if: None,
            poll_seconds: 60,
            timeout_seconds: 3600,
            repo: None,
            receipt_stem: None,
            idle_label: None,
            prompt: None,
            prompt_file: None,
            agent: None,
            model: None,
            permissions_profile: None,
            mcp_profile: None,
            command: Vec::new(),
            cwd: None,
        }
    }
}

// --------------------------------------------------------------------------- retro

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct RetroMarkers {
    pub start: String,
    pub end: String,
}

impl Default for RetroMarkers {
    fn default() -> Self {
        Self {
            start: "<!-- poulpe-retro:start -->".into(),
            end: "<!-- poulpe-retro:end -->".into(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct RetroPhaseConfig {
    pub id: String,
    pub label: String,
    /// Skill names whose invocation signals this phase.
    pub skills: Vec<String>,
    /// Command regex patterns whose execution signals this phase.
    pub command_patterns: Vec<String>,
    /// Match sessions by orchestrator role (`master` or `worker`).
    pub role: Option<String>,
    /// Match a post-stage worker session by stage id.
    pub stage: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ModelPrice {
    /// $ per million input tokens.
    pub input: f64,
    /// $ per million output tokens.
    pub output: f64,
    /// $ per million cache read tokens.
    pub cache_read: f64,
    /// Multiplier applied to input price for 5-minute cache writes (default 1.25).
    pub cache_write_5m_mult: f64,
    /// Multiplier applied to input price for 1-hour cache writes (default 2.0).
    pub cache_write_1h_mult: f64,
}

impl Default for ModelPrice {
    fn default() -> Self {
        Self {
            input: 0.0,
            output: 0.0,
            cache_read: 0.0,
            cache_write_5m_mult: 1.25,
            cache_write_1h_mult: 2.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct RetroConfig {
    pub enabled: bool,
    pub output_file: String,
    pub markers: RetroMarkers,
    pub engaged_cap_seconds: i64,
    pub phases: Vec<RetroPhaseConfig>,
    pub pricing: IndexMap<String, ModelPrice>,
}

impl Default for RetroConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            output_file: "briefs/{anchor}/retrospective.md".into(),
            markers: RetroMarkers::default(),
            engaged_cap_seconds: 300,
            phases: vec![
                RetroPhaseConfig {
                    id: "orchestrate".into(),
                    label: "1. Orchestrate (master)".into(),
                    role: Some("master".into()),
                    ..Default::default()
                },
                RetroPhaseConfig {
                    id: "implement".into(),
                    label: "2. Implement (workers)".into(),
                    role: Some("worker".into()),
                    ..Default::default()
                },
            ],
            pricing: default_pricing(),
        }
    }
}

pub fn default_pricing() -> IndexMap<String, ModelPrice> {
    let entries: &[(&str, f64, f64, f64)] = &[
        // Anthropic Claude
        ("claude-opus-4", 5.0, 25.0, 0.50),
        ("claude-sonnet-4-6", 3.0, 15.0, 0.30),
        ("claude-sonnet-4", 3.0, 15.0, 0.30),
        ("claude-haiku-4-5", 1.0, 5.0, 0.10),
        ("claude-haiku-4", 1.0, 5.0, 0.10),
        // OpenAI / Codex
        ("gpt-5", 2.5, 10.0, 0.25),
        ("o3", 2.0, 8.0, 0.50),
        ("o4-mini", 1.1, 4.4, 0.275),
        // Google Gemini / Antigravity
        ("gemini-2.5-pro", 1.25, 10.0, 0.31),
        ("gemini-2.5-flash", 0.15, 0.60, 0.0375),
    ];
    let mut map = IndexMap::new();
    for &(prefix, input, output, cache_read) in entries {
        map.insert(
            prefix.into(),
            ModelPrice {
                input,
                output,
                cache_read,
                cache_write_5m_mult: 1.25,
                cache_write_1h_mult: 2.0,
            },
        );
    }
    map
}
