# Poulpe

**Poulpe** (*octopus*) is a standalone, YAML/JSON-configurable multi-agent AI workflow orchestrator written in Rust with a Ratatui + tmux dashboard.

One orchestrating **master** session coordinates many interactive **worker** sessions across repositories (or isolated git worktrees in a single repo), drives DAG dependencies via explicit receipts, runs configurable post-merge stages (merge wait, security/review sessions, custom commands, retrospective & cost analytics), and adapts cleanly across **Claude Code**, **Antigravity (`agy`)**, **Codex**, **Copilot**, or custom CLI agents.

## Install

### Prebuilt Binary (macOS & Linux, no Rust required)

Every push to `main` builds and publishes prebuilt binaries (`darwin-arm64`, `darwin-x86_64`, `linux-x86_64`, `linux-arm64`) to GitHub Releases.

```sh
# Install or update to the latest main build (into ~/.local/bin)
curl -fsSL https://raw.githubusercontent.com/Sangrene/poulpe/main/install.sh | sh

# Or from a local checkout (also works for private repos via `gh auth login`)
./install.sh

# Install a pinned version or custom bin directory
POULPE_VERSION=0.1.0 ./install.sh
POULPE_BIN_DIR=/usr/local/bin ./install.sh

# Once installed, upgrade the current binary in place anytime
poulpe upgrade
poulpe upgrade --check              # check for a newer release without installing
poulpe upgrade --version 0.1.0      # install a specific version tag
```

### From Source

```sh
cargo install --path .
```

## Quick Start

```sh
# Option A: Interactive AI-guided setup (interviews you, writes + validates poulpe.yaml/json,
#           and offers to prefill `service-map/` via `poulpe map`)
poulpe setup                         # auto-detects claude / agy / codex / copilot
poulpe setup --agent agy --format json --output poulpe.json

# Option B: Fast non-AI preset scaffolding
poulpe init --preset multi-repo      # or: single-repo | full-sdlc
poulpe init --format json            # JSON config instead of YAML

# Map your codebases into `service-map/` (read-only agent session, refreshable per repo anytime)
poulpe map                           # or: poulpe map api-service

# Verify tmux, detected agents, models, service-map freshness, and integrations
poulpe doctor

# Author & validate briefs (optional `refine`, or go straight to `dispatch`!)
poulpe refine "Webhook notifications"   # optional (disable via `refine.enabled: false`)
poulpe dispatch --anchor FEAT-42        # drafts contract.md (human gate!) -> briefs -> `poulpe check`
poulpe check FEAT-42                    # mechanical validation of contract, repos, DAG, invariants

# Start orchestration & open the interactive TUI dashboard
poulpe start FEAT-42
poulpe
```

## Providing Configuration

Poulpe loads YAML (`poulpe.yaml` / `poulpe.yml`) or JSON (`poulpe.json`) in this precedence order:

1. `--config <PATH>` CLI flag (works with any subcommand, e.g. `poulpe --config ./workflow.yaml doctor`)
2. `POULPE_CONFIG=<PATH>` environment variable
3. `POULPE_ROOT=<DIR>` environment variable (discovers `poulpe.{yaml,yml,json}` at or above `<DIR>`)
4. Automatic upward search from the current working directory (`poulpe.yaml` → `poulpe.yml` → `poulpe.json`)

Workers, hooks, and tmux windows automatically inherit `POULPE_ROOT` and `POULPE_CONFIG` so sessions running in sibling repos or worktrees always resolve the same config.

- Validate & inspect resolved defaults: `poulpe config validate`
- Export JSON Schema for editor autocompletion: `poulpe config schema > poulpe.schema.json`
- **Full reference of every YAML/JSON key, enum value, default, and precedence rule**: [docs/configuration.md](docs/configuration.md)

---

## How-To Guide

### Core Concepts (30-Second Mental Model)

| Concept | Meaning |
|---|---|
| **Anchor** | One unit of work (e.g. `FEAT-42`, `BUG-108`, or `MIGRATION-1`). All briefs, state, and outputs for that work are grouped under this ID. |
| **Contract (`contract.md`)** | Optional shared interface agreement (API shapes, payloads, error cases, merge order) read by every worker so repos stay aligned. |
| **Brief (`<STEM>.md`)** | One scoped task file for a single repository (or worktree) with YAML front matter (`ticket`, `repo`, `after`, optional `kind`). |
| **Master & Workers** | One orchestrating **master** session in the workspace root + one live interactive **worker** session per repo in tmux. Humans watch and steer them in the TUI. |
| **Receipt** | Explicit completion signal filed by a worker (`poulpe report <ANCHOR> <STEM> done\|blocked ...`). Poulpe never infers completion from silence. |

---

### 1. Multi-Repo Feature Workflow (`dag` lane)

#### Step 1 — Create Briefs (via `poulpe dispatch`, or by hand)

Use `poulpe dispatch` (optionally preceded by `poulpe map` and `poulpe refine`) to draft a human-approved `contract.md` and per-repo briefs, verified with `poulpe check <ANCHOR>`:

```sh
# Optional (for larger teams): refine idea -> numbered acceptance criteria in stories/
poulpe refine "Add webhook notifications"

# Dispatch directly from a refined story, a ticket key, or a feature description
poulpe dispatch --anchor FEAT-42 "Add webhook notifications"

# Mechanically verify contract approval, repo resolution, DAG acyclicity, and invariants
poulpe check FEAT-42
```

Small teams can set `refine.enabled: false` in `poulpe.yaml` and jump straight into `poulpe dispatch`. You can also customize authoring either by **overriding** a skill (`refine.skill: my-refine`, `dispatch.skill: my-dispatch`) or **extending** Poulpe's defaults (`extra_instructions`, `extra_instructions_file`, `context_files`) without forking `.agents/skills/poulpe-*`.

The resulting folder under your configured `workspace.artifacts_dir` (default `briefs/`) looks like:

```text
briefs/
└── FEAT-42/
    ├── contract.md
    ├── FEAT-42-api-service.md
    └── FEAT-42-web-app.md
```

**`briefs/FEAT-42/contract.md`** (shared interface across repos):
```markdown
---
anchor: FEAT-42
status: approved
---

# FEAT-42 — Webhook Notifications

## Operations
- `POST /api/v1/webhooks` -> `{ id, url, events[] }` (201) | `422` invalid URL
- `GET /api/v1/webhooks` -> `{ items: Webhook[] }`

## Merge order
1. `api-service`
2. `web-app`
```

**`briefs/FEAT-42/FEAT-42-api-service.md`** (no dependencies — starts immediately):
```markdown
---
ticket: FEAT-42
repo: api-service
after: []
---

# FEAT-42 — Add webhook CRUD endpoints — api-service

## Goal
Expose `POST /api/v1/webhooks` and `GET /api/v1/webhooks` per `contract.md`.

## Acceptance Criteria
- Valid URLs persist and return `201`.
- Invalid URLs return `422` with field errors.
- Unit + integration tests pass.
```

**`briefs/FEAT-42/FEAT-42-web-app.md`** (waits until `api-service` reports `done`):
```markdown
---
ticket: FEAT-42
repo: web-app
after: [FEAT-42-api-service]
---

# FEAT-42 — Add webhook settings screen — web-app

## Goal
Build the Settings -> Webhooks page calling the endpoints defined in `contract.md`.
```

> **Tip — Automatic branch naming:** Poulpe parses the `# <KEY> — <Summary> — <repo>` heading and `kind:` front-matter field using `git.branch_templates`. The briefs above automatically get branches `feature/FEAT-42-add-webhook-crud-endpoints` and `feature/FEAT-42-add-webhook-settings-screen` (or `fix/...` when `kind: bug`).

#### Step 2 — Start & Watch

```sh
# Start the orchestrating master (optionally overriding agent or models)
poulpe start FEAT-42
# or: poulpe start FEAT-42 --agent claude --model claude-opus-4 --worker-model claude-sonnet-4-6

# Open the interactive TUI dashboard
poulpe
```

#### Step 3 — What Happens During the Run

1. **Plan**: The master runs `poulpe plan FEAT-42`:
   ```text
   pending  FEAT-42-api-service                           READY
   pending  FEAT-42-web-app                               waits on FEAT-42-api-service
   ```
2. **Dispatch**: The master runs `poulpe send FEAT-42 --ready`, which spawns an interactive worker session in `../api-service` (tmux window `FEAT-42/api-service`) seeded with the brief, contract path, branch name, and report command.
3. **Human-in-the-loop monitoring**: The master sleeps on `poulpe wait FEAT-42`. If the worker hits a permission prompt or stalls, you see `NEEDS INPUT` / `STALE` in the dashboard (and the master alerts you). Press `Enter` then `Tab` in the TUI to interact directly with that worker pane.
4. **Receipt & DAG advance**: When `api-service` finishes tests and opens a PR, the worker runs:
   ```sh
   poulpe report FEAT-42 FEAT-42-api-service done \
     --pr https://github.com/org/api-service/pull/128 \
     --note "CRUD endpoints + 6 tests green"
   ```
   Poulpe records the receipt, optionally syncs the brief into the PR description (`pr_sync`), wakes the master, and marks `FEAT-42-web-app` as `READY`. The master sends `FEAT-42-web-app` next.
5. **Post-stages**: Once every brief reports `done`, Poulpe prints `ALL DONE` along with the next configured stage command (for example `poulpe stage merged FEAT-42 --wait` → `poulpe stage security FEAT-42` → `poulpe retro FEAT-42`).

#### Step 4 — Expected Result

When the anchor completes, you end up with:
- **One branch and one PR per repository** (later briefs for the same repo append commits to that same branch & PR).
- **Auditable local receipts & state** under `.poulpe/FEAT-42/` (`state.json`, `receipts/<stem>.json`, `live/<who>.json`).
- **Retrospective report** at `briefs/FEAT-42/retrospective.md` containing per-worker & per-phase token usage, engaged time, API-equivalent cost, PR status, and a `## How it went` narrative (re-running `poulpe retro FEAT-42` updates only the figures between markers).

---

### 2. Single-Repo / Monorepo Parallel Workers (`worktrees` topology)

If all your code lives in one repository, set `workspace.topology: worktrees` (see [examples/minimal-single-repo.yaml](examples/minimal-single-repo.yaml)) and assign logical worker names in each brief's `repo:` field (e.g. `backend`, `frontend`, `worker-a`, `worker-b`):

```text
.poulpe-briefs/
└── TASK-7/
    ├── TASK-7-backend.md    # repo: backend, after: []
    └── TASK-7-frontend.md   # repo: frontend, after: []
```

When `poulpe send TASK-7 --ready` runs:
- Poulpe automatically creates isolated git worktrees at `.poulpe/worktrees/TASK-7/backend` and `.poulpe/worktrees/TASK-7/frontend`.
- Both workers implement in parallel without stepping on each other's working tree or index.
- Each worker creates its own branch and reports `done` via `poulpe report TASK-7 <STEM> done`.

---

### 3. Staged Gate Workflow (e.g. Bug Investigation → Approval → Fix)

For `kind: staged` lanes (such as `bug`), you **do not** need to write briefs ahead of time — just pass the anchor/ticket key:

```sh
poulpe start BUG-108 --lane bug
```

1. **Investigate**: The master investigates read-only and writes the configured `gate_file` (e.g. `briefs/BUG-108/investigation.md`) with YAML front matter:
   ```yaml
   ---
   verdict: bug           # or: already-fixed | duplicate | works-as-designed | needs-info
   confidence: verified
   repos: [web-app]
   security: skip         # optional: bypasses any post-stage with matching `skip_if`
   ---
   ```
2. **Human gate**: The dashboard marks `BUG-108` as `awaiting your go`. You review the diagnosis in the master pane and approve, reject, or adjust it.
   - If the verdict is in `closed_verdicts` (e.g. `already-fixed`, `duplicate`), the anchor closes cleanly with no code changes.
   - If approved as a `bug`, the master writes `contract.md` + `kind: bug` briefs (`fix/BUG-108-...`) and transitions seamlessly into the DAG worker loop + post-stages (skipping any stage whose `skip_if` condition matches).

---

### 4. Batch Pool Workflow (e.g. Bulk Bug Triage)

For `kind: pool` lanes (such as `triage`), Poulpe coordinates a bounded pool of parallel child sessions:

```sh
# Start a pool run (using default_query, a custom --query, or explicit --keys)
poulpe pool triage start --limit 10 --parallel 3
# or: poulpe pool triage start --keys PROJ-101,PROJ-102,PROJ-103
```

1. **Sweep**: Poulpe creates `triage/TRIAGE-YYYYMMDD/tickets.json` and launches the pool master. The master populates `tickets` with each item's `sweep` decision (`investigate`, `needs-info`, `duplicate`, `skip`) and waits for your go-ahead.
2. **Parallel execution**: The master loops `poulpe pool triage next <RUN>` and `poulpe pool triage wait <RUN>`, keeping up to `parallel` child sessions open at once and automatically closing idle sessions once they report.
3. **Expected result**: One `briefs/<KEY>/investigation.md` per investigated item + an aggregated summary report at `triage/<RUN>/triage.md` ready for your review. To take any confirmed bug straight to its fix, run `poulpe start <KEY> --lane bug`.

---

### 5. Day-to-Day Steering & Recovery in the Dashboard

Run `poulpe` anytime to attach to the Ratatui dashboard:

| View | Key | Action |
|---|---|---|
| **Lane list** | `Tab` / `[` `]` | Switch between configured lanes (e.g. Features, Bugs, Triage) |
| **Lane list** | `j` / `k`, `Enter` | Select and open an anchor (prompts to reopen closed sessions) |
| **Lane list** | `s` / `n` / `o` | Start selected anchor / start a new anchor ID / reopen closed sessions |
| **Inside anchor** | `Enter` / `Tab` / `z` | View selected session on right / focus cursor in pane / zoom pane |
| **Inside anchor** | `1`–`5` or `[` `]` | Switch detail tabs (`Briefs`, `Repos`, `PRs`, `Tracker`, `Blockers`) |
| **Inside anchor** | `S` / `y` | Send ready briefs (with confirmation) / type a message into selected session |
| **Inside anchor** | `Esc` / `q` | Back to lane list / quit dashboard (sessions keep running in tmux) |

After a reboot or closed terminal, resume every master and worker in its exact previous conversation with:

```sh
poulpe reopen FEAT-42
```

---

## Key Features

- **100% YAML or JSON configurable** (`poulpe.yaml`, `poulpe.yml`, or `poulpe.json`) with exported JSON Schema (`poulpe config schema`) and semantic validation (`poulpe config validate`).
- **Multi-agent auto-detection & unified drivers**: works seamlessly across `claude`, `antigravity` (`agy`), `codex`, `copilot`, and config-defined `custom` CLI agents.
- **Granular model selection**: configure separate models for the orchestrating master (`agents.master_model`), default implementation workers (`agents.worker_model`), per-repo overrides (`agents.models_by_repo.<repo>` or `workspace.repos.<repo>.model`), per-lane overrides (`lanes.<id>.master_model` / `worker_model`), per-stage overrides (`post_stages[].model`), or one-off CLI overrides (`--model`, `--worker-model`).
- **Flexible workspace topologies**:
  - `sibling_repos` — orchestrator root with sibling service repositories
  - `explicit_map` — custom repo path / branch / agent / model map
  - `worktrees` — single-repo / monorepo parallel workers using automatic isolated git worktrees
  - `hosted_libraries` — shared libraries executed inside a host service's nested checkout
- **Composable workflow lanes & post-stages**:
  - `dag` — brief dependency DAG execution
  - `staged` — pre-DAG investigation/RFC phase with human gate -> brief DAG -> post-stages
  - `pool` — batch sweep + parallel child session pool (`start`, `next`, `wait`, `status`, `retry`)
  - Ordered `post_stages`: `merge_wait`, `worker_session` (with `skip_if` front-matter conditions), `command`, and `retro`.
- **Opt-in integrations**: GitHub (`gh`), GitLab (`glab`), Jira, GitHub Issues, Linear, Git-log docs sync, custom shell commands, and multi-agent transcript cost retrospectives.

## CLI Overview

```sh
poulpe                                           # Open Ratatui TUI dashboard
poulpe setup [--map | --no-map]                  # Interactive AI-guided config setup
poulpe map [REPO...] [--dry-run]                 # Investigate codebases -> service-map/
poulpe refine [TOPIC...] [--force] [--dry-run]   # Optional idea -> stories/ specs session
poulpe dispatch [INPUT...] [--anchor ID]         # Draft contract.md (gate) + briefs + check
poulpe check ANCHOR [--strict]                   # Mechanically verify contract, repos & DAG
poulpe skills list | sync [--force]              # Inspect or refresh built-in .agents/skills/
poulpe start ANCHOR [--lane feature] [--agent auto] [--model M] [--worker-model M]
poulpe plan ANCHOR                               # Inspect brief DAG & readiness
poulpe send ANCHOR --ready                       # Spawn/feed workers for ready briefs
poulpe status ANCHOR                             # Per-worker progress, agent/model & live state
poulpe wait ANCHOR                               # Block until receipt or attention event
poulpe report ANCHOR STEM done --pr URL --note "…"
poulpe stage merged ANCHOR --wait                # Run any configured post-stage
poulpe stage security ANCHOR                     # Launch a worker_session post-stage
poulpe retro ANCHOR                              # Generate cost & usage retrospective
poulpe pool triage start|next|wait|status|retry  # Drive a batch pool lane
poulpe reopen ANCHOR                             # Resume closed agent sessions
poulpe say ANCHOR WHO "text"                     # Relay a human decision to a session
poulpe peek ANCHOR WHO [--lines 40]              # Read-only capture of a session screen
poulpe upgrade [--check] [--version TAG]         # Self-update the installed poulpe binary
```

See [examples/](examples/) for ready-to-use configs, including [minimal-single-repo.yaml](examples/minimal-single-repo.yaml), [minimal-single-repo.json](examples/minimal-single-repo.json), and [full-reference.yaml](examples/full-reference.yaml).
