# Poulpe Configuration Reference

Poulpe is configured with a single **YAML** (`poulpe.yaml` / `poulpe.yml`) or **JSON** (`poulpe.json`) file. Both formats deserialize into the exact same schema and support the exact same keys.

---

## 1. How to Provide a Config File to Poulpe

Poulpe resolves its configuration and workspace root in the following **strict precedence order**:

| Priority | Mechanism | How it works |
|---|---|---|
| **1** | `--config <PATH>` CLI flag | Global flag accepted with any subcommand (e.g. `poulpe --config ./custom.yaml doctor` or `poulpe start T-1 --config ../poulpe.json`). The config file's parent directory becomes the workspace root. |
| **2** | `POULPE_CONFIG=<PATH>` env var | Explicit path to a YAML or JSON config file. The file's parent directory becomes the workspace root. |
| **3** | `POULPE_ROOT=<DIR>` env var | Sets the workspace root to `<DIR>` and looks for `poulpe.yaml`, `poulpe.yml`, or `poulpe.json` at or above `<DIR>`. If none exists, Poulpe runs with built-in defaults rooted at `<DIR>`. |
| **4** | Automatic directory walk | Starting from the current working directory (`$PWD`), Poulpe walks upward through ancestor directories checking `poulpe.yaml`, then `poulpe.yml`, then `poulpe.json` in each directory. |

If none of the above locates a config file, Poulpe exits with an error suggesting `poulpe init` or setting `POULPE_CONFIG` / `POULPE_ROOT`.

### Propagation to Workers, Hooks, and tmux Sessions

Whenever Poulpe spawns a master, worker, post-stage session, or TUI window, it injects `POULPE_ROOT` and `POULPE_CONFIG` (plus `POULPE_TMUX_SOCKET` if set) into the generated hook commands, status-line command, and `poulpe report` instructions. That means workers executing inside sibling repositories or git worktrees always resolve the exact same config file without needing extra flags.

### AI-Guided Interactive Setup (`poulpe setup`)

If you prefer not to write `poulpe.yaml` by hand, run:

```sh
poulpe setup                                    # Auto-detects claude / agy / codex / copilot
poulpe setup --agent claude --model claude-opus-4
poulpe setup --format json -o my-poulpe.json
poulpe setup --dry-run                          # Preview detected workspace & prompt without launching
```

`poulpe setup` scans your workspace (git branch, remote/forge, sibling repos, existing `.agents/`/`.claude/` folders, installed agents), launches your coding agent interactively in the terminal with this full configuration reference, interviews you on topology, models, lanes, stages, and integrations, writes the file, and validates it automatically with `poulpe config validate` and `poulpe doctor`.

### Validation, Inspection, and IDE Autocompletion

```sh
# Validate the active config and print the normalized YAML with all defaults filled in
poulpe config validate
poulpe --config ./my-workflow.yaml config validate

# Check config, tmux, installed agents, resolved models, and integrations
poulpe doctor

# Export the full JSON Schema (for VS Code / JetBrains / yaml-language-server)
poulpe config schema > poulpe.schema.json
```

To get live editor autocompletion and validation in YAML, add this comment at line 1 of `poulpe.yaml`:

```yaml
# yaml-language-server: $schema=./poulpe.schema.json
```

In JSON (`poulpe.json`), add `"$schema": "./poulpe.schema.json"` at the top level.

---

## 2. Top-Level Fields

| Key | Type | Default | Description |
|---|---|---|---|
| `version` | `u32` | `1` | Schema version. Must be `1`. |
| `project` | `string` | `"poulpe"` | Human-readable project name. Used in the TUI header and to compute the default tmux session name (`poulpe-<project>`). |

---

## 3. `tmux`

Controls the tmux server session and staleness detection.

| Key | Type | Default | Description |
|---|---|---|---|
| `tmux.session` | `string` | `""` | Explicit tmux session name. When empty, defaults to `poulpe-<project>` (or `poulpe` when `project` is `"poulpe"`), isolating multiple Poulpe workspaces on the same machine. |
| `tmux.stale_seconds` | `i64` | `600` | Number of seconds a session can stay in `working` state with no hook activity before being flagged `STALE`. |

---

## 4. `workspace`

Controls repository layout, artifact/brief directories, runtime state storage, per-repo overrides, and hosted shared libraries.

| Key | Type | Default | Description |
|---|---|---|---|
| `workspace.topology` | enum | `"sibling_repos"` | How repositories are laid out on disk. Allowed values:<ul><li>`sibling_repos` — repos live as sibling directories under `workspace.repos_dir`.</li><li>`explicit_map` — every repo must be mapped under `workspace.repos.<name>.path`.</li><li>`worktrees` — single-repo / monorepo mode; Poulpe automatically creates isolated git worktrees under `workspace.worktrees_dir` per `(anchor, worker)`.</li></ul> |
| `workspace.repos_dir` | `string` | `".."` | Base directory for `sibling_repos` lookup (absolute or relative to workspace root). |
| `workspace.artifacts_dir` | `string` | `"briefs"` | Directory holding per-anchor folders (`<artifacts_dir>/<ANCHOR>/`) containing contracts, briefs, gate files, and retrospectives. |
| `workspace.state_dir` | `string` | `".poulpe"` | Local (gitignored) runtime state directory storing `<state_dir>/<ANCHOR>/{state.json, receipts/, live/, *.seed.md, *.settings.json}`. Can be customized to reuse an existing state directory (e.g. `".orchestrator"`). |
| `workspace.service_map_dir` | `string` | `"service-map"` | Directory holding component/service map docs (`index.md` + `<repo>.md`) generated by `poulpe map` and read by `poulpe refine` / `poulpe dispatch`. |
| `workspace.stories_dir` | `string` | `"stories"` | Directory holding refined specs/stories written by `poulpe refine` and read by `poulpe dispatch`. |
| `workspace.product_docs` | `string \| null` | `null` | Optional path (file or directory, e.g. `"wiki/index.md"` or `"docs/"`) describing existing product behavior for `poulpe refine` / `poulpe dispatch`. |
| `workspace.worktrees_dir` | `string \| null` | `null` | Directory where git worktrees are created in `worktrees` topology. Defaults to `<state_dir>/worktrees`. |
| `workspace.repo_name_normalization` | `bool` | `true` | When `true`, matches both hyphens (`-`) and underscores (`_`) interchangeably when resolving repo paths, `workspace.repos`, `agents.models_by_repo`, `agents.agents_by_repo`, and hosted libraries. |

### `workspace.repos.<repo_name>`

Optional per-repository configuration map (`IndexMap<String, RepoConfig>`). Works in **any** topology (overrides sibling discovery or worktree defaults when `path` is set).

| Key | Type | Default | Description |
|---|---|---|---|
| `path` | `string \| null` | `null` | Path to the repo checkout (absolute or relative to workspace root). Required for all repos when `topology: explicit_map`. |
| `description` | `string \| null` | `null` | Short human summary of what this component/repo owns (surfaced to `poulpe map` and `poulpe dispatch`). |
| `doc` | `string \| null` | `null` | Explicit path to this component's architecture/service-map doc (defaults to `<service_map_dir>/<repo>.md`). |
| `base_branch` | `string \| null` | `null` | Overrides `git.base_branch` for this repository. |
| `agent` | `string \| null` | `null` | Overrides the coding agent driver for workers in this repository (highest precedence). |
| `model` | `string \| null` | `null` | Overrides the LLM model for implementation workers in this repository (highest precedence). |

### `workspace.hosted_libraries`

For shared libraries that have no standalone checkout and are edited inside a consuming host service (e.g., Python editable installs under `.venv/src/<lib>`).

| Key | Type | Default | Description |
|---|---|---|---|
| `hosted_libraries.names` | `string[]` | `[]` | List of library repo names. Briefs targeting these run inside the first dependent service repo (or `--host LIB=SERVICE`). |
| `hosted_libraries.path_template` | `string` | `"{host_dir}/.venv/src/{lib}"` | Path template inside the host repo. Variables: `{host_dir}`, `{lib}`. |

---

## 5. `agents` (Multi-Agent Detection & Model Selection)

Controls coding agent selection, auto-detection, per-role/per-repo model selection, and custom CLI adapters.

| Key | Type | Default | Description |
|---|---|---|---|
| `agents.default` | `string` | `"auto"` | Default agent driver. Allowed values: `"auto"`, `"claude"`, `"antigravity"` (alias `"agy"`), `"codex"`, `"copilot"`, or any custom key defined in `agents.drivers`. |
| `agents.worker_agent` | `string \| null` | `null` | Optional separate default agent for implementation workers (e.g. `claude` master + `codex` workers). Falls back to `agents.default`. |
| `agents.agents_by_repo` | `map<repo, agent>` | `{}` | Per-repo agent overrides (`repo_name -> agent_id`). |
| `agents.master_model` | `string \| null` | `null` | Default model for orchestrating master sessions (passed via the agent's `--model` flag). |
| `agents.worker_model` | `string \| null` | `null` | Default model for implementation worker sessions. |
| `agents.models_by_repo` | `map<repo, model>` | `{}` | Per-repo implementation model overrides (`repo_name -> model_name`). |
| `agents.detect_order` | `string[]` | `["claude", "antigravity", "codex", "copilot"]` | Preference order used when `agents.default` (or resolved spec) is `"auto"`. |

### Auto-Detection Order (when agent is `"auto"`)

1. Active parent-agent environment variables (`CLAUDECODE` → `claude`, `ANTIGRAVITY_CLI` → `antigravity`, `CODEX_SANDBOX`/`CODEX_THREAD_ID` → `codex`, `COPILOT_CLI` → `copilot`) if that binary is on `PATH`.
2. Workspace convention files (`.claude/CLAUDE.md` or `.claude/settings.json` → `claude`, `.agents/hooks.json` → `antigravity`, `.codex/config.toml` → `codex`, `.github/copilot-instructions.md` → `copilot`) if that binary is on `PATH`.
3. First installed binary on `PATH` in `agents.detect_order`.
4. First installed binary of any known driver, else first entry in `agents.detect_order`.

### Agent & Model Resolution Precedence

- **Master agent**: CLI `--agent` → `lanes.<id>.agent` → `POULPE_AGENT` env → `agents.default`
- **Worker agent (for `<repo>`)**: `workspace.repos.<repo>.agent` → `agents.agents_by_repo.<repo>` → anchor's master agent → `agents.worker_agent` → `agents.default`
- **Master model**: CLI `--model` → `lanes.<id>.master_model` → `agents.master_model` → *(agent CLI default)*
- **Worker model (for `<repo>`)**: `workspace.repos.<repo>.model` → `agents.models_by_repo.<repo>` → CLI `--worker-model` → `lanes.<id>.worker_model` → `agents.worker_model` → *(agent CLI default)*
- **Post-stage `worker_session` model**: `post_stages[].model` → worker model for `stage.repo` → *(agent CLI default)*

### `agents.drivers.<driver_id>`

Overrides settings for a built-in driver (`claude`, `antigravity`, `codex`, `copilot`) **or** defines a brand-new custom CLI agent.

| Key | Type | Default | Description |
|---|---|---|---|
| `binary` | `string \| null` | driver default | Custom binary name or absolute path (e.g. `"/opt/bin/claude"`). |
| `extra_args` | `string[]` | `[]` | Extra CLI arguments appended on launch/resume. |
| `trust_check` | `bool \| null` | `true` (Claude) | For `claude`, checks `~/.claude.json` for `hasTrustDialogAccepted` before first launch and surfaces a `NEEDS INPUT` alert if the trust dialog will block hooks. |
| `launch_template` | `string \| null` | custom default | Shell command template for custom drivers. Variables: `{bin}`, `{model_flag}`, `{add_dirs}`, `{extra}`, `{seed_file}`, `{prompt}`. |
| `resume_template` | `string \| null` | custom default | Shell resume template for custom drivers. Variables: `{bin}`, `{model_flag}`, `{add_dirs}`, `{extra}`, `{session_id}`. |
| `model_flag` | `string \| null` | `"--model {model}"` | Model CLI flag template for custom drivers. |
| `add_dir_flag` | `string \| null` | `"--add-dir {dir}"` | Extra workspace dir flag template for custom drivers. |
| `input_prompt_patterns` | `string[]` | `[]` | Additional regexes matched against the bottom of the tmux pane to detect `NEEDS INPUT` on drivers without native notification hooks. |

---

## 6. `git`

Controls branch naming, base branch, and single-branch invariants.

| Key | Type | Default | Description |
|---|---|---|---|
| `git.base_branch` | `string` | `"main"` | Default branch workers branch from and target with PRs (e.g. `"master"`). Can be overridden per repo via `workspace.repos.<repo>.base_branch`. |
| `git.remote` | `string` | `"origin"` | Git remote name used in prompts and ahead/behind comparisons. |
| `git.one_branch_per_repo` | `bool` | `true` | Enforces one branch and one PR per repository across all briefs of an anchor (subsequent briefs use `brief_continue`). |
| `git.forbid_new_branch_in_brief` | `bool` | `true` | Rejects `poulpe send` if a brief contains unnegated text demanding a new/separate branch or PR (overridable with `--force`). |
| `git.branch_templates` | `map<kind, tpl>` | `default: "feature/{ticket}-{slug}"`<br>`bug: "fix/{ticket}-{slug}"` | Branch name templates keyed by brief front-matter `kind:` (falls back to `default`). Variables: `{ticket}`, `{slug}`, `{repo}`, `{stem}`. |
| `git.slug_max_len` | `usize` | `40` | Maximum character length of `{slug}` derived from the brief's `# H1` title (trimmed at a word boundary). |
| `git.title_separator` | `string` | `" — "` | Separator used to extract the summary portion from a brief's `# H1` heading (e.g. `# KEY — Summary — repo`). |

---

## 7. `forge` (Optional Git Forge Integration)

Disabled by default (`type: none`). Enables PR lookup, CI/review display in the TUI, `pr-sync` brief embedding, and `merge_wait` post-stages.

| Key | Type | Default | Description |
|---|---|---|---|
| `forge.type` | enum | `"none"` | Allowed values: `none`, `github` (uses `gh`), `gitlab` (uses `glab`), `command` (custom shell scripts). |
| `forge.refresh_seconds` | `u64` | `60` | Background TUI refresh interval for PR status (minimum 15s). |
| `forge.pr_sync.enabled` | `bool` | `true` | When `forge.type != none`, automatically embeds sent briefs into the PR/MR description on `poulpe report ... done --pr <url>`. |
| `forge.pr_sync.start_marker` | `string` | `"<!-- poulpe-briefs:start -->"` | Opening HTML comment marker in the PR body. |
| `forge.pr_sync.end_marker` | `string` | `"<!-- poulpe-briefs:end -->"` | Closing HTML comment marker in the PR body. |
| `forge.pr_sync.item_marker` | `string` | `"<!-- brief:{stem} -->"` | Per-brief marker inside the synced block (`{stem}` is interpolated and parsed back). |
| `forge.view_cmd` | `string[]` | `[]` | Required for `type: command`. Command returning JSON `{ "url", "title", "state", "draft", "review", "checks", "author", "merge_commit", "body" }`. Variables: `{url}`, `{branch}`, `{repo_dir}`. |
| `forge.edit_body_cmd` | `string[]` | `[]` | For `type: command` + `pr_sync`. Receives the rendered briefs block on stdin. Variables: `{url}`. |
| `forge.me_cmd` | `string[]` | `[]` | Optional for `type: command`. Command printing the current forge username. |

---

## 8. `tracker` (Optional Issue Tracker Integration)

Disabled by default (`type: none`). Enables issue status/assignee/summary fetching, issue-type validation on `start`, and opt-in forward-only auto-transitions.

| Key | Type | Default | Description |
|---|---|---|---|
| `tracker.type` | enum | `"none"` | Allowed values: `none`, `jira`, `github_issues` (uses `gh`), `linear` (GraphQL), `command`. |
| `tracker.base_url` | `string \| null` | `null` | Direct Jira base URL (takes precedence over `base_url_env`). |
| `tracker.base_url_env` | `string` | `"JIRA_BASE_URL"` | Environment variable holding the tracker base URL. |
| `tracker.token_env` | `string` | `"JIRA_BEARER_TOKEN"` | Environment variable holding the API bearer/access token (for Jira or Linear). |
| `tracker.env_file` | `string \| null` | `null` | Optional `.env` file path (relative to workspace root) used as fallback if env vars are unset. |
| `tracker.key_pattern` | `string \| null` | `null` | Optional regex validating anchor keys when a lane restricts `allowed_tracker_types` (e.g. `"^[A-Z][A-Z0-9]+-\\d+$"`). |
| `tracker.refresh_seconds` | `u64` | `60` | Background TUI refresh interval for tracker issues (minimum 15s). |
| `tracker.status_flow` | `string[]` | `[]` | Ordered workflow statuses from earliest to latest. Used by `auto_transition` to guarantee transitions only ever move forward. |
| `tracker.dashboard_status_rules.done_statuses` | `string[]` | `[]` | Tracker statuses treated as closed/done in the dashboard. |
| `tracker.dashboard_status_rules.reopened_statuses` | `string[]` | `[]` | Tracker statuses indicating a finished anchor was reopened. |
| `tracker.dashboard_status_rules.external_statuses` | `string[]` | `[]` | Tracker statuses indicating work progressed outside Poulpe (e.g. QA/Deployed). |
| `tracker.fetch_cmd` | `string[]` | `[]` | Required for `type: command`. Receives comma-separated `{keys}` and prints JSON `{ "<KEY>": { "status", "category", "summary", "assignee", "issue_type" } }`. |
| `tracker.me_cmd` | `string[]` | `[]` | Optional for `type: command`. Prints the current tracker user's display name. |

### `tracker.auto_transition`

Optional forward-only status transition rules.

| Key | Type | Default | Description |
|---|---|---|---|
| `opt_in_file` | `string` | `""` | Artifact file inside `<artifacts_dir>/<anchor>/` checked for opt-in (e.g. `"investigation.md"`). If empty, opt-in is always active. |
| `opt_in_key` | `string` | `""` | Front-matter key to check (e.g. `"jira"`). |
| `opt_in_value` | `string` | `""` | Required front-matter value (case-insensitive, e.g. `"follow"`). |
| `min_status` | `string` | `""` | Minimum current status in `status_flow` required before Poulpe will auto-move the ticket (prevents moving tickets before human gate start). |
| `command` | `string[]` | `[]` | Command executed to perform the transition. Variables: `{key}`, `{target}`. |
| `on_pr_opened` | `string \| null` | `null` | Target status when a worker runs `poulpe report ... done --pr <url>`. |
| `on_all_merged` | `string \| null` | `null` | Target status when a `merge_wait` stage sees `ALL MERGED`. |
| `timeout_seconds` | `u64` | `30` (when `0`) | Maximum seconds to wait for `command` before killing it. |

---

## 9. `docs_sync` (Optional Docs / Wiki Sync Integration)

Disabled by default (`type: none`). Tracks whether documentation/wiki entries were updated for an anchor's tickets.

| Key | Type | Default | Description |
|---|---|---|---|
| `docs_sync.type` | enum | `"none"` | Allowed values: `none`, `git_log`, `command`. |
| `docs_sync.repo_dir` | `string` | `"wiki"` | Path to the docs/wiki git repository or submodule (relative to workspace root). |
| `docs_sync.log_file` | `string` | `"wiki/log.md"` | Changelog/sync log file parsed for ticket/story mentions. |
| `docs_sync.auto_pull_on_start` | `bool` | `false` | Fast-forward pulls `repo_dir` from `origin` on `start` / `reopen` (safe: skips if local edits or unpushed commits exist). |
| `docs_sync.entry_regex` | `string` | `"^## \\[(\\d{4}-\\d{2}-\\d{2})\\]"` | Regex whose capture group 1 is the date of each log entry line. |
| `docs_sync.stories_dir` | `string \| null` | `null` | Optional directory of story markdown files with `id:` and `jira:` front-matter fields so log entries naming a story ID also count as syncing its ticket key. |
| `docs_sync.block_until_synced` | `bool` | `false` | Flag unsynced docs as a dashboard blocker. |
| `docs_sync.check_cmd` | `string[]` | `[]` | Custom shell command for `type: command`. |

---

## 10. `permissions` & `mcp`

Named profiles referenced by lanes (`permissions_profile`, `pool_permissions_profile`, `mcp_profile`) and `worker_session` post-stages.

### `permissions.profiles.<profile_name>`

| Key | Type | Default | Description |
|---|---|---|---|
| `extends` | `string[]` | `[]` | Parent profile names to inherit rules from (cycles are rejected during validation). |
| `allow` | `string[]` | `[]` | Allowed tool/command rules (e.g. `"Edit(briefs/{anchor}/**)"`, `"Bash(poulpe peek *)"`). |
| `deny` | `string[]` | `[]` | Explicitly denied tool/command rules. |

### `mcp.profiles.<profile_name>.servers.<server_name>`

| Key | Type | Default | Description |
|---|---|---|---|
| `command` | `string` | `""` | Executable to launch the MCP server (e.g. `"python3"`, `"npx"`). |
| `args` | `string[]` | `[]` | Arguments passed to `command`. |
| `env` | `map<string, string>` | `{}` | Environment variables for the MCP server process. |

**Template variables available in `permissions` and `mcp` profiles:**
`{anchor}`, `{run}`, `{root}`, `{artifacts_dir}`, `{poulpe}`.

---

## 11. `prompts`

Overrides the built-in prompt templates delivered to workers. For each prompt, inline text takes precedence over `*_file` (resolved relative to workspace root), which takes precedence over Poulpe's built-in default.

| Key | File Variant | Purpose |
|---|---|---|
| `prompts.worker_rules` | `prompts.worker_rules_file` | System/rules preamble sent when spawning a new worker (or on `--resend`). |
| `prompts.brief_first` | `prompts.brief_first_file` | First brief delivered to a repo (create new branch + open PR). |
| `prompts.brief_continue` | `prompts.brief_continue_file` | Subsequent brief for the same repo (reuse existing branch + PR). |
| `prompts.brief_library` | `prompts.brief_library_file` | First brief targeting a `hosted_libraries` entry inside a host service. |

**Template variables available in worker & brief prompts:**
`{head}`, `{anchor}`, `{ticket}`, `{stem}`, `{path}`, `{repo}`, `{contract}`, `{branch}`, `{base_branch}`, `{remote}`, `{poulpe}` (alias `{orch}`), `{stack}`, `{libnote}`, plus `{lib}` and `{libpath}` for hosted library briefs.

---

## 12. Pre-Orchestration Authoring (`map`, `refine`, `dispatch`)

Controls the foreground interactive authoring sessions that run *before* `poulpe start <ANCHOR>` (outside the TUI). Every stage supports **full override** (`skill`, `prompt`, or `prompt_file`) *and* **lightweight extension** (`extra_instructions`, `extra_instructions_file`, `context_files`) so teams can either keep Poulpe's maintained default skills (`poulpe-map`, `poulpe-refine`, `poulpe-dispatch`) or swap in their own (e.g. Jira/Linear workflows).

### `map` (`poulpe map [repo...]`)

Investigates configured repositories (or modules in `worktrees` topology) read-only and generates/refreshes `<service_map_dir>/{index,<repo>}.md` with git commit stamps and mandatory `## Unknowns`. Can be chained automatically at the end of `poulpe setup` (`poulpe setup --map` or interactive prompt; disable with `--no-map`).

| Key | Type | Default | Description |
|---|---|---|---|
| `map.agent` | `string \| null` | `agents.default` | Override coding agent driver for `poulpe map`. |
| `map.model` | `string \| null` | `agents.master_model` | Override LLM model for `poulpe map`. |
| `map.skill` | `string \| null` | `"poulpe-map"` | Skill invoked by `poulpe map`. Set to a custom skill name to fully override. |
| `map.prompt` / `map.prompt_file` | `string \| null` | built-in | Full custom prompt override. Variables: `{service_map_dir}`, `{repos}`, `{root}`, `{date}`, `{poulpe}`, `{skill}`. |
| `map.extra_instructions` / `map.extra_instructions_file` | `string \| null` | `null` | Instructions appended to the prompt to extend the default skill without forking it. |
| `map.context_files` | `string[]` | `[]` | Extra workspace files/dirs listed for the agent to read. |
| `map.permissions_profile` / `map.mcp_profile` | `string \| null` | `null` | Optional named profiles from `permissions.profiles` / `mcp.profiles`. |
| `map.stale_commits` | `u32` | `25` | Commits behind `HEAD` before `poulpe doctor` flags a service-map page as `STALE` (`0` disables). |

### `refine` (`poulpe refine [topic...]`) — Optional

Discusses a rough feature idea and turns it into scoped spec/story files under `workspace.stories_dir` with numbered acceptance criteria. **Optional**: smaller teams can set `refine.enabled: false` and go straight to `poulpe dispatch`.

| Key | Type | Default | Description |
|---|---|---|---|
| `refine.enabled` | `bool` | `true` | Set `false` to skip refinement by default (`poulpe refine --force` overrides). |
| `refine.agent` | `string \| null` | `agents.default` | Override coding agent driver for `poulpe refine`. |
| `refine.model` | `string \| null` | `agents.master_model` | Override LLM model for `poulpe refine`. |
| `refine.skill` | `string \| null` | `"poulpe-refine"` | Skill invoked by `poulpe refine` (e.g. set `"po-refine"` to fully override). |
| `refine.prompt` / `refine.prompt_file` | `string \| null` | built-in | Full custom prompt override. Variables: `{stories_dir}`, `{service_map_dir}`, `{product_docs}`, `{topic}`, `{root}`, `{poulpe}`, `{skill}`. |
| `refine.extra_instructions` / `refine.extra_instructions_file` | `string \| null` | `null` | Extend the default skill (e.g. add tracker creation rules) without forking `poulpe-refine`. |
| `refine.context_files` | `string[]` | `[]` | Extra files/dirs the agent should consult. |
| `refine.permissions_profile` / `refine.mcp_profile` | `string \| null` | `null` | Optional named profiles from `permissions.profiles` / `mcp.profiles`. |

### `dispatch` (`poulpe dispatch` & `poulpe check <ANCHOR>`)

Turns a refined story, tracker key, or direct feature idea into a human-approved `contract.md` and per-component briefs under `<artifacts_dir>/<ANCHOR>/`, then verifies invariants with `poulpe check <ANCHOR>`.

| Key | Type | Default | Description |
|---|---|---|---|
| `dispatch.agent` | `string \| null` | `agents.default` | Override coding agent driver for `poulpe dispatch`. |
| `dispatch.model` | `string \| null` | `agents.master_model` | Override LLM model for `poulpe dispatch`. |
| `dispatch.skill` | `string \| null` | `"poulpe-dispatch"` | Skill invoked by `poulpe dispatch` (e.g. set `"dispatch"` to fully override). |
| `dispatch.prompt` / `dispatch.prompt_file` | `string \| null` | built-in | Full custom prompt override. Variables: `{anchor}`, `{input}`, `{lane}`, `{artifacts_dir}`, `{contract_file}`, `{service_map_dir}`, `{stories_dir}`, `{product_docs}`, `{repos}`, `{root}`, `{poulpe}`, `{skill}`. |
| `dispatch.extra_instructions` / `dispatch.extra_instructions_file` | `string \| null` | `null` | Extend `poulpe-dispatch` (e.g. comment briefs on Jira/Linear or trigger QA handoff) without forking it. |
| `dispatch.context_files` | `string[]` | `[]` | Extra files/dirs the agent should consult. |
| `dispatch.permissions_profile` / `dispatch.mcp_profile` | `string \| null` | `null` | Optional named profiles from `permissions.profiles` / `mcp.profiles`. |
| `dispatch.default_lane` | `string \| null` | first DAG lane | Default target lane for dispatched anchors. |
| `dispatch.require_approved_contract` | `bool` | `false` | When `true`, `poulpe check` and `poulpe send` require `contract.md` front matter `status: approved`. When `false`, explicit `status: draft` is still blocked while missing `status:` stays allowed for backward compatibility. |
| `dispatch.forbid_preclear` | `bool` | `true` | Reject briefs containing phrases that pre-clear downstream verification/review agents. |
| `dispatch.validate_repos` | `bool` | `true` | Verify every brief's `repo:` resolves to a configured repo/worktree/hosted library. |
| `dispatch.max_batch_size` | `u32 \| null` | `null` | Optional soft cap on unique tickets per anchor (warns in `poulpe check` when exceeded). |
| `dispatch.requirement_id_pattern` | `string \| null` | `null` | Optional regex for requirement/scenario IDs (e.g. `"(?:US\|AC)-\\d+(?:/S\\d+)?"`). When set, `poulpe check` verifies every ID in `contract.md`/`spec.md` is covered by at least one brief. |

---

## 13. `lanes` & `post_stages`

Config must define at least one lane under `lanes.<lane_id>`. Each lane gets its own tab in the Ratatui TUI.

### Common Lane Fields (`lanes.<lane_id>`)

| Key | Type | Default | Description |
|---|---|---|---|
| `label` | `string` | `"Features"` | Display title shown in the TUI tab bar. |
| `kind` | enum | `"dag"` | Workflow engine type:<ul><li>`dag` — Brief dependency DAG (`plan`, `send`, `wait`, `report`) + `post_stages`.</li><li>`staged` — Pre-DAG gate phase (produces `gate_file`, waits for human gate) → optional DAG execution → `post_stages`. Can also be spawned in pool mode by a `pool` lane.</li><li>`pool` — Batch sweep + parallel child session pool (`poulpe pool <lane> start\|next\|wait\|status\|retry`).</li></ul> |
| `shortcut` | `char \| null` | `'s'` | Single-key shortcut in the TUI lane view to start an anchor/run in this lane. |
| `agent` | `string \| null` | `null` | Override agent driver for masters in this lane. |
| `master_model` | `string \| null` | `null` | Override model for orchestrating masters in this lane. |
| `worker_model` | `string \| null` | `null` | Override default model for implementation workers in this lane. |
| `master_prompt` / `master_prompt_file` | `string \| null` | built-in | Master seed prompt template. Variables: `{anchor}`, `{run}`, `{lane}`. |
| `contract_file` | `string \| null` | `"contract.md"` | Shared contract filename inside `<artifacts_dir>/<anchor>/`. Set to `""` or `null` to make contracts optional. |
| `allowed_tracker_types` | `string[]` | `[]` | When `tracker` is enabled, refuses `poulpe start` unless the ticket's issue type matches one of these values (e.g. `["Bug", "Defect"]`). |
| `permissions_profile` | `string \| null` | `null` | Named profile from `permissions.profiles` attached to this lane's master. |
| `mcp_profile` | `string \| null` | `null` | Named profile from `mcp.profiles` attached to this lane's master (not attached in pool mode). |
| `tui_columns` | `string[]` | `[]` | Optional custom column list for the TUI table. |
| `post_stages` | `PostStageConfig[]` | `[]` | Ordered pipeline stages executed after all DAG briefs report `done`. |

### Additional Fields for `kind: staged`

| Key | Type | Default | Description |
|---|---|---|---|
| `gate_file` | `string \| null` | `null` | Artifact file written during the pre-DAG phase (e.g. `"investigation.md"`). Its YAML front matter drives verdicts, skip rules, and TUI columns. |
| `pool_mode_prompt` / `pool_mode_prompt_file` | `string \| null` | built-in | Master prompt used when spawned by a `pool` lane (autonomous read-only mode). |
| `pool_receipt_stem` | `string` | `"investigation"` | Receipt stem filed by a pool-mode child session (`poulpe report <KEY> <stem> done`). |
| `pool_permissions_profile` | `string \| null` | `null` | Narrower permission profile applied when running in pool mode (falls back to `permissions_profile`). |
| `closed_verdicts` | `string[]` | `[]` | Front-matter `verdict:` values that mark the anchor closed/finished without implementation (e.g. `["already-fixed", "duplicate"]`). |
| `waiting_verdicts` | `string[]` | `[]` | Front-matter `verdict:` values shown as waiting (e.g. `["needs-info", "needs-decision"]`). |
| `actionable_verdicts` | `string[]` | `[]` | Front-matter `verdict:` values ready to advance to implementation (e.g. `["bug"]`). |

### Additional Fields for `kind: pool`

| Key | Type | Default | Description |
|---|---|---|---|
| `child_lane` | `string \| null` | `null` | **Required** for `pool` lanes. Lane ID spawned for each queued item. |
| `run_prefix` | `string \| null` | `"RUN-%Y%m%d"` | `strftime` template for generating pool run IDs (e.g. `"TRIAGE-%Y%m%d"`). |
| `runs_dir` | `string \| null` | `"runs"` | Directory storing pool run folders (`<runs_dir>/<RUN>/`). |
| `manifest_file` | `string` | `"tickets.json"` | JSON manifest filename inside each pool run folder. |
| `report_file` | `string` | `"report.md"` | Summary report filename inside each pool run folder. |
| `default_parallel` | `u32` | `3` | Default maximum concurrent child sessions for `poulpe pool <lane> next`. |
| `default_query` | `string \| null` | `null` | Default tracker query written into new pool manifests. |
| `waiting_query` | `string \| null` | `null` | Optional secondary query for previously waiting items to re-check. |

### `post_stages[]`

Run with `poulpe stage <id> <ANCHOR> [--wait] [--force] [--timeout N]` (or `poulpe retro <ANCHOR>` for `retro`).

| Key | Type | Default | Applies to | Description |
|---|---|---|---|---|
| `id` | `string` | *(required)* | All | Unique stage identifier within the lane (used in CLI `poulpe stage <id> <ANCHOR>`). |
| `type` | enum | `"merge_wait"` | All | One of `merge_wait`, `worker_session`, `retro`, `command`. |
| `requires_stages` | `string[]` | `[]` | All | Prerequisite stage IDs that must succeed (or be skipped) first. |
| `skip_if` | object \| `null` | `null` | All | Front-matter condition `{ file, front_matter_key, equals }`. When matched in `<artifacts_dir>/<anchor>/<file>`, the stage is bypassed unless `--force` is passed. |
| `poll_seconds` | `u64` | `60` | `merge_wait` | Seconds between forge merge polls (minimum 5s). |
| `timeout_seconds` | `u64` | `3600` | `merge_wait` | Default `--wait` timeout in seconds. |
| `repo` | `string \| null` | *(required)* | `worker_session` | Repository name where the stage session is launched. |
| `receipt_stem` | `string \| null` | `id` | `worker_session` | Receipt stem used in `poulpe report <ANCHOR> <stem> done\|blocked`. |
| `idle_label` | `string \| null` | `"IDLE, waiting for the human"` | `worker_session` | Status label shown when the stage session pauses at a human gate. |
| `prompt` / `prompt_file` | `string \| null` | built-in | `worker_session` | Seed prompt template. Variables: `{anchor}`, `{stage_id}`, `{receipt_stem}`, `{briefs}`, `{prs}`, `{poulpe}` (`{orch}`). |
| `agent` | `string \| null` | worker default | `worker_session` | Override agent driver for this stage session. |
| `model` | `string \| null` | worker default | `worker_session` | Override LLM model for this stage session. |
| `permissions_profile` | `string \| null` | `null` | `worker_session` | Optional permission profile for the stage session. |
| `mcp_profile` | `string \| null` | `null` | `worker_session` | Optional MCP profile for the stage session. |
| `command` | `string[]` | *(required)* | `command` | Executable and arguments. Variables: `{anchor}`, `{root}`, `{artifacts_dir}`. |
| `cwd` | `string \| null` | workspace root | `command` | Working directory for `command` (absolute or relative to workspace root). |

---

## 13. `retro` (Retrospective & Cost Analytics)

| Key | Type | Default | Description |
|---|---|---|---|
| `retro.enabled` | `bool` | `true` | Enable or disable `poulpe retro` and retro blockers in the TUI. |
| `retro.output_file` | `string` | `"briefs/{anchor}/retrospective.md"` | Output markdown path (supports `{anchor}`). |
| `retro.markers.start` | `string` | `"<!-- poulpe-retro:start -->"` | Opening marker for auto-generated figures (content outside markers is preserved across re-runs). |
| `retro.markers.end` | `string` | `"<!-- poulpe-retro:end -->"` | Closing marker for auto-generated figures. |
| `retro.engaged_cap_seconds` | `i64` | `300` | Gaps between transcript events longer than this count as away time, not engaged time. |
| `retro.phases[]` | `RetroPhaseConfig[]` | master + worker | Lifecycle phases reported in the cost table: `{ id, label, skills[], command_patterns[], role ("master"\|"worker"), stage }`. |
| `retro.pricing.<model_prefix>` | `ModelPrice` | built-in table | Token pricing ($ per 1M tokens) matched by longest model name prefix: `{ input, output, cache_read, cache_write_5m_mult (1.25), cache_write_1h_mult (2.0) }`. Built-in defaults include Claude 4, GPT-5/o3/o4-mini, and Gemini 2.5 prefixes. |

---

## 14. Environment Variables

| Variable | Description |
|---|---|
| `POULPE_CONFIG` | Explicit path to `poulpe.yaml` / `poulpe.yml` / `poulpe.json`. |
| `POULPE_ROOT` | Workspace root directory (used if `POULPE_CONFIG` is unset). |
| `POULPE_AGENT` | Override default coding agent (`claude`, `antigravity`, `codex`, `copilot`, custom). |
| `POULPE_TMUX_SOCKET` | Run against an isolated tmux server (`tmux -L <name>`), useful for testing or separate environments. |
| `POULPE_AGENT_BIN` | Override executable path for all agent drivers (useful for stubs/testing). |
| `POULPE_DASH_CMD` | Override command launched in tmux window `dash` (useful for headless tests). |
| `JIRA_BASE_URL` / `JIRA_BEARER_TOKEN` | Default env vars for `tracker.type: jira` (customizable via `base_url_env` / `token_env`). |
| `CLAUDE_CONFIG_DIR` | Respected by the Claude driver for `~/.claude.json` trust check and transcript discovery. |

---

## 15. Complete Annotated Example

See the ready-to-use examples in [examples/](../examples/):

- [examples/full-reference.yaml](../examples/full-reference.yaml) — Annotated kitchen-sink reference showing **every** supported key, enum, and option (all 3 lane kinds, hosted libraries, permission & MCP profiles, `skip_if`, forge, tracker, docs sync, retro & pricing)
- [examples/minimal-single-repo.yaml](../examples/minimal-single-repo.yaml) — ~25-line monorepo / worktrees setup with zero external services
- [examples/minimal-single-repo.json](../examples/minimal-single-repo.json) — JSON equivalent with per-repo model override
