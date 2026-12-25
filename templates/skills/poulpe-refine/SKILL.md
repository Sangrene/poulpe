---
name: poulpe-refine
description: Optional feature refinement skill for Poulpe. Turns a rough feature idea into one or more scoped, independently deliverable specs/stories with numbered, testable acceptance criteria grounded in existing product docs and the component map. Works with or without an external issue tracker.
---

# Poulpe Refine (Idea → Spec / Stories → Acceptance Criteria)

You are helping the user turn a feature idea or problem statement into crisp, testable specification(s) stored under `<stories_dir>/` before dispatching briefs to implementation repositories.

You **never** write production code, **never** decompose into per-repo briefs here (that is `poulpe dispatch`), and **never** mutate an external tracker without an explicit dry-run and human go-ahead.

## Protocol — Two Steps, One Checkpoint

### Step A — Scope & Story

Do **not** write detailed acceptance criteria yet. Ground the request first:

1. **Read what exists.**
   - If `product_docs` is configured, check its index/relevant pages first. Never assume behavior without checking.
   - If `<service_map_dir>/index.md` exists, skim it to understand system boundaries and what is assertable.
   - If the project has tracker instructions or existing files in `<stories_dir>/`, check for overlapping or already-planned work.
2. **Report, then propose:**
   - What exists today (cited by file/doc path, or note when docs are absent);
   - Any overlapping existing stories/tickets;
   - The concrete gap;
   - One or more proposed slices — sized so each is independently deliverable (if the idea is really multiple stories, split it and name the smallest useful slice).
3. **Write draft spec file(s)** under `<stories_dir>/<ID>-<slug>.md` (story/problem + context + scope only — no detailed criteria yet) and **stop** for human confirmation unless the user explicitly asked to go straight through.

### Step B — Acceptance Criteria

Only after the user accepts or redirects the scope:

1. Append numbered, testable acceptance criteria to each confirmed file (use declarative Gherkin `Scenario:` blocks or concise numbered behavioral criteria matching the project's convention).
2. Assign every criterion a **permanent ID** (e.g., `# US-1/S1`, `AC-1`, etc.) so downstream briefs and tests can trace coverage.
3. Cover **error paths, validation, permissions, and edge cases** — a spec with only the happy path is unfinished.
4. Keep criteria **declarative, not UI-imperative** (describe capability and outcomes, not button clicks or internal code mechanics).
5. Put open questions, deliberate exclusions, and unassertable behaviors in `## Notes` / `## Out of scope`.
6. Summarize the criteria as a concise ID → intent table and tell the user how to move to `poulpe dispatch`.

## Spec File Shape (`<stories_dir>/<ID>-<slug>.md`)

```markdown
---
id: US-1
title: <Short title>
status: refined        # draft | refined | dispatched | shipped
sources: []            # docs/files actually read
updated: YYYY-MM-DD
---

# US-1 — <Short title>

## Problem & Goal
Who needs this, what capability they want, and why.

## Context
What exists today and the gap this closes (3–4 sentences max).

## Acceptance Criteria
Numbered, declarative, testable behaviors (happy paths + error/edge paths) with permanent IDs.

## Notes
Open questions, deliberate exclusions, or scenarios needing a missing test harness.

## Out of Scope
Related work deliberately deferred to another slice.
```

## Hard Rules

- **Never invent existing product behavior.** Cite what you read; if docs are silent, say so.
- **Agents propose, humans cut.** Keep specs lean and wait at Step A before expanding criteria.
- **Never write to external trackers (Jira, GitHub Issues, Linear) without explicit human approval** in the current turn, dry-run first.
- **Do not write contracts or per-repo briefs here.** Once the spec is ready, hand off cleanly to `poulpe dispatch`.
