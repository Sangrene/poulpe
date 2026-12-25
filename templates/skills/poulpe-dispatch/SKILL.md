---
name: poulpe-dispatch
description: Feature dispatch skill for Poulpe. Turns a refined spec, tracker ticket, or direct feature description into a human-approved shared `contract.md` and scoped per-component briefs under `<artifacts_dir>/<ANCHOR>/`, mechanically verified with `poulpe check <ANCHOR>` before handing off to `poulpe start <ANCHOR>`.
---

# Poulpe Dispatch (Spec / Idea → Contract → Per-Component Briefs)

You prepare cross-component (or multi-worktree) work for orchestration. Your output is `<artifacts_dir>/<ANCHOR>/contract.md` plus one brief per component task (`<ANCHOR>-<repo>.md` or `<TICKET>-<repo>.md`).

You work **strictly read-only** on production repositories. Never edit production code and never spawn workers yourself — once `poulpe check <ANCHOR>` passes, the user hands off to `poulpe start <ANCHOR>` (a fresh master session).

## Protocol — Four Steps, One Mandatory Gate

### Step 1 — Confirm Scope & Anchor

- Accepts a refined story from `<stories_dir>/`, an issue/ticket reference, **or** a direct feature description (skipping `poulpe refine` is completely normal for small teams or clear technical tasks).
- **If you skipped `poulpe refine`** (working from a direct feature idea or unrefined ticket) and `product_docs` is configured, read its index and relevant pages first so the scope, edge cases, and acceptance criteria are grounded in what the product does today. If the docs are silent on an area, say so explicitly rather than guessing.
- Confirm the `<ANCHOR>` ID (e.g. `FEAT-42` or a clean slug like `WEBHOOK-NOTIFICATIONS`).
- If the request bundles too many independent tickets (e.g. above `max_batch_size`), propose splitting before drafting a bloated contract.
- If the requirements are genuinely ambiguous, ask targeted clarifying questions before decomposing.

### Step 2 — Decompose Across Components

1. Read `<service_map_dir>/index.md` and the page of every component the work might touch (if the map is missing or stale, inspect the target repos read-only and note gaps in `## Unknowns`).
2. Assign every requirement/behavior to its **owning component(s)** and expected **test level** (unit, integration, API/contract, UI/e2e, or flag as unassertable if no harness exists).
3. Determine cross-component **dependencies and merge order** (`after:` edges). Remember:
   - Same-repo briefs are always executed sequentially on **one branch and one PR per repo**.
   - Hosted shared libraries run inside their consuming host service.

### Step 3 — Draft the Contract, Then STOP at the Human Gate

Write `<artifacts_dir>/<ANCHOR>/contract.md` with `status: draft`:

```markdown
---
anchor: <ANCHOR>
status: draft            # flip to `approved` ONLY after explicit human go-ahead
approved_by:             # name + date
---

# Contract — <Title>

## Operations & Interfaces
Every API endpoint, GraphQL/RPC signature, event/queue payload, schema change, nullability rule, and error case shared across components.

## Component Split & Merge Order
1. `<repo-a>` — what it owns and why it lands first (or "no ordering constraint")
2. `<repo-b>` — what it owns, depends on `<repo-a>`

## Decisions
Verbatim human decisions made at the approval gate (dated).

## Unknowns
Anything the service map or source did not answer. Never hide guesses.
```

Present:
1. Ownership table (`requirement/behavior → component → test level`);
2. The proposed contract (`contract.md`);
3. Merge order and reasons;
4. Every `Unknowns` entry or unassertable requirement.

**STOP HERE.** Wait for explicit human approval of the contract and merge order. This is the highest-leverage gate in the workflow: fixing a cross-service mistake here costs a paragraph instead of multiple PRs. Apply corrections verbatim into `## Decisions`, then set `status: approved` and `approved_by` **only** after explicit approval in the current turn.

### Step 4 — Write & Mechanically Verify Briefs

Only after `contract.md` is `status: approved`:

1. Write one brief per component task at `<artifacts_dir>/<ANCHOR>/<STEM>.md`:

```markdown
---
ticket: <TICKET_OR_ANCHOR>
repo: <repo-name>
anchor: <ANCHOR>
contract: contract.md
after: []                # stems that must report done first, e.g. [<ANCHOR>-api-service]
---

# <TICKET_OR_ANCHOR> — <Concise Summary> — <repo-name>

## Goal
What this component must achieve (reference any spec/story IDs).

## Contract
Pointer only: `contract.md` (name the relevant sections/operations — never copy the contract, copies drift).

## Owned Requirements / Scenarios
List the behaviors this component owns (with IDs verbatim if using numbered scenarios/criteria) and the expected test level.

## Not Owned Here
| Requirement / Behavior | Owner |
|---|---|
| ... | `<other-repo>` |

## Constraints
Facts this repo's worker cannot discover on its own (authoritative service, backward compatibility, feature flags, missing harness notes). Facts only.
```

2. Run `poulpe check <ANCHOR>` and fix every `ERROR` (and review every `WARN`) until clean.
3. Report the generated files, remind the user to review/commit them, and print the handoff command:
   `poulpe start <ANCHOR>` (or open `poulpe`).

## Hard Rules

- **Human approval before briefs.** Never write briefs before `contract.md` is explicitly approved.
- **State what, never how.** Specify goals, contracts, and testable behaviors — never prescribe internal hooks, helper names, or control flow inside files a worker owns.
- **Pre-clear nothing.** Never tell a downstream worker or verifier that a deviation/violation is "expected", "acceptable", or should not be flagged.
- **One branch and one PR per repo.** Never ask a brief to open a new/separate branch or PR — Poulpe enforces this mechanically.
- **Never invent product behavior or system facts.** Ground product claims in `product_docs` (especially when `poulpe refine` was skipped) and architecture claims in `<service_map_dir>/` or source you actually read. Carry gaps into `## Unknowns`.
- **Always finish with `poulpe check <ANCHOR>`.** Do not hand off unchecked briefs.
