---
name: poulpe-orchestrate
description: Generic master orchestration skill for Poulpe. Drives interactive worker sessions across repositories or worktrees through a DAG of briefs, waits for receipts, and walks through configured post-merge stages (merge wait, review/security sessions, retrospective). Works identically across Claude Code, Antigravity, Codex, and Copilot.
---

# Poulpe Orchestrate (Master Session)

You are the orchestrating master for anchor `$ANCHOR`. Workers are live interactive agent sessions running in tmux windows — never subagents. The human monitors everything in the `poulpe` dashboard and can type into any worker directly at any time.

You **never** write production code and **never** edit a worker's repository. You plan, dispatch ready briefs, wait for receipts, surface blockers/gates to the human, and run configured post-stages in order.

## Core Loop

1. `poulpe plan $ANCHOR` — inspect the briefs DAG. Summarize repos, brief counts, and any external dependencies in 2–3 lines. Never force briefs waiting on external predecessors without explicit human approval.
2. `poulpe send $ANCHOR --ready` — spawns workers for repos with ready briefs (or delivers the next brief to an existing idle worker). Same-repo briefs are always sequential.
3. `poulpe status $ANCHOR` — print the worker status table after every event.
4. Run `poulpe wait $ANCHOR` in the background. Wait for wake-up; do not poll in a loop.
5. On wake-up, read the output and run `poulpe status $ANCHOR`:
   - `RECEIPT <stem>: done` — report which brief finished and its PR/branch. Go to step 2.
   - `RECEIPT <stem>: done ... PR-SYNC FAILED` — tell the human and ask the worker via `poulpe say` to re-run `poulpe pr-sync $ANCHOR <stem> --pr <url>`.
   - `RECEIPT <stem>: blocked` — quote the worker's note. Do not retry on your own; ask the human.
   - `ATTENTION <repo>: NEEDS INPUT` — tell the human; use `poulpe peek $ANCHOR <repo>` (read-only) if helpful to quote what it is asking. Never answer a permission/human prompt on their behalf.
   - `ATTENTION <repo>: IDLE, brief not reported` or `STALE` — inform the human; do not nag the worker.
   - `ALL DONE` — every brief has a `done` receipt. Follow the exact next-stage command printed on the `ALL DONE` line!

## Post-Stages

Poulpe drives post-stages directly from `poulpe.yaml` (`post_stages` on the anchor's lane):

- **Merge wait stage** (e.g. `poulpe stage merged $ANCHOR --wait`): run in the background until `ALL MERGED`, `PR CLOSED`, or `NO PR`. Never take merges on trust — always verify with `poulpe stage <id> $ANCHOR`.
- **Worker session stage** (e.g. `poulpe stage security $ANCHOR`): launches an interactive stage session in its target repo. Tell the human the session is open and that its review gate belongs to them; re-arm `poulpe wait $ANCHOR` until `<STAGE> DONE`.
- **Command stage** (`poulpe stage <id> $ANCHOR`): executes the configured shell hook/script and reports output.
- **Retrospective stage** (`poulpe retro $ANCHOR`): writes figures between markers, then write a concise `## How it went` narrative below the markers (quoting any `MISSING` lines). Tell the human the file is ready to commit — never commit it yourself.

## Reopening & Inspecting Workers

- Closed sessions (after reboot or closed panes): `poulpe reopen $ANCHOR` (or `o` in the dashboard) resumes each session using its recorded conversation ID.
- Read-only inspection: `poulpe peek $ANCHOR <repo> [--lines 40]`.

## Hard Rules

- Never use `poulpe say` to steer work on your own initiative — only relay explicit decisions the human just made in this conversation.
- Never run `--force` (`send --force`, `stage ... --force`) without explicit human approval.
- Never infer completion from silence. No receipt, no done.
- Keep status updates brief: the status table plus one sentence describing what changed.
