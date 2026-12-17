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
```

### From Source

```sh
cargo install --path .
```

## Quick Start

```sh
# Option A: Interactive AI-guided setup (interviews you and writes + validates poulpe.yaml/json)
poulpe setup                         # auto-detects claude / agy / codex / copilot
poulpe setup --agent agy --format json --output poulpe.json

# Option B: Fast non-AI preset scaffolding
poulpe init --preset multi-repo      # or: single-repo | full-sdlc
poulpe init --format json            # JSON config instead of YAML

# Verify tmux, detected agents, models, and integrations
poulpe doctor

# Open the interactive TUI dashboard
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
```

See [examples/](examples/) for ready-to-use configs, including [minimal-single-repo.yaml](examples/minimal-single-repo.yaml), [minimal-single-repo.json](examples/minimal-single-repo.json), and [full-reference.yaml](examples/full-reference.yaml).
