---
name: poulpe-map
description: Read-only codebase investigation skill for Poulpe. Inspects configured repositories (or modules in a single-repo workspace) and writes/refreshes `<service_map_dir>/index.md` and per-component `<component>.md` pages with commit stamps, ownership boundaries, interfaces, and explicit unknowns so `poulpe dispatch` can split work accurately.
---

# Poulpe Map (Component / Service Map)

You are mapping the software components of this workspace into `<service_map_dir>/` (`index.md` plus one `<component>.md` page per repository or major module). Your job is strictly **read-only investigation** of target codebases — never edit production repositories.

## Protocol

1. **Confirm scope.** If there are many repositories or a single-repo monorepo (`worktrees` topology), briefly confirm which repos or logical modules to map before diving deep.
2. **Investigate each target component read-only** from real source files (manifests, entrypoints, route/GraphQL/RPC schemas, database models, queues/events, docker-compose / infra manifests, test config). Never guess or invent architecture.
3. **Write one page per component** at `<service_map_dir>/<component>.md` using the shape below. The filename stem must match the `repo:` name that briefs will use.
4. **Write or update `<service_map_dir>/index.md`**:
   - Table of all components (name, kind/surface, role, test harness status).
   - `## Cross-cutting facts`: shared databases, shared libraries, message queues/events, auth model, deployment/env assumptions.
   - `## Known gaps`: anything not yet checked out or verified.
5. **Verify.** Run `poulpe doctor` to verify the map pages and commit stamps are detected cleanly, and tell the user the files are ready to commit.

## Component Page Shape (`<service_map_dir>/<component>.md`)

```markdown
---
component: <name>
kind: service          # service | frontend | library | infra | module
commit: <short-sha>    # exact HEAD commit inspected (from the run context)
updated: YYYY-MM-DD
harness: yes           # yes | partial | none (whether automated tests exist)
---

# <name>

One-line summary of the component's role, language/framework, and path.

## Owns
Domain concepts, data models, or state this component is authoritative for.

## Exposes
HTTP routes, GraphQL/gRPC/CLI/library APIs, UI surfaces — what others integrate against.

## Consumes & Depends On
Other services, shared libraries (with version/pin if relevant), databases, queues, external APIs.

## Ownership Hints
Which kinds of requirements/changes belong here — and explicitly what does **not** belong here.

## Unknowns
Mandatory. List everything not verified from source (e.g., runtime wiring, undocumented jobs, missing test layers). Never leave empty without cause.
```

## Hard Rules

- **State what is, not what should be.** Describe the system as built.
- **Cite `file:line`** for surprising wiring or non-obvious ownership boundaries.
- **Never copy secrets, tokens, or credentials** from `.env` or compose files — reference env var names only.
- **Always stamp `commit:` and `updated:`** in YAML front matter so `poulpe doctor` can flag staleness as repos evolve.
- **Always include `## Unknowns`.** A page that claims completeness it does not have causes broken contracts during dispatch.
