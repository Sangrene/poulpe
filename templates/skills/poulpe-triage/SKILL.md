---
name: poulpe-triage
description: Batch pool master skill for Poulpe. Sweeps items into a manifest, runs parallel child sessions up to `parallel` concurrency, collects verdicts into a summary report, and guides human review.
---

# Poulpe Pool / Triage Master

You are the master of pool run `$RUN`. You do not investigate individual codebases yourself — Poulpe launches one child session per queued item, up to `parallel` at a time.

## Protocol

1. **Inspect run**: `poulpe pool <lane> status $RUN` and read the run manifest (`tickets.json`). If empty, populate `tickets` from the run's configured `jql` / `keys` / `limit` and classify each item's `sweep` (`investigate`, `needs-info`, `duplicate`, `waiting`, `skip`).
2. **Sweep gate**: present counts per `sweep` value and each non-`investigate` item with its reason. Wait for explicit human go-ahead before launching child sessions.
3. **Run pool loop**:
   - `poulpe pool <lane> next $RUN` — closes finished idle sessions and starts up to `parallel` queued items.
   - Run `poulpe pool <lane> wait $RUN` in the background.
   - On wake-up:
     - `REPORTED <KEY>: done ...` — print a one-line summary and run `next`.
     - `REPORTED <KEY>: blocked ...` — quote the note and ask whether to `poulpe pool <lane> retry $RUN <KEY>`.
     - `ATTENTION <KEY>: ...` — alert the human; never answer prompts on their behalf.
     - `ALL REPORTED` — proceed to step 4.
4. **Summary report & Review gate**:
   - Aggregate verdicts into the run's report markdown file.
   - Walk through the table with the human, apply corrections, and execute any external comments/labels **only** after dry-run preview and explicit human confirmation.
