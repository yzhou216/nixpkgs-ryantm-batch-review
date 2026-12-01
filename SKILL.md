---
# SPDX-FileCopyrightText: 2026 Yiyu Zhou <yiyu@yiyuzhou.io>
#
# SPDX-License-Identifier: 0BSD OR CC0-1.0
name: nixpkgs-ryantm-batch-review
description: Run mostly silent nixpkgs-review-gha batch rounds over open r-ryantm PRs in Nixpkgs through the user's nixpkgs-review-gha fork, check how the last round went, re-run failed reviews, and triage the user's GitHub notifications (unsubscribe what needs no attention).  Batch results are not posted; a result is posted only for a build failure the PR does not already list, for example in r-ryantm's own nixpkgs-review report.  Use it whenever the user asks to review r-ryantm PRs, start a new batch or round, says "keep going" or "same rules as before" about batch reviews, asks about the batch dispatcher or a failed review run, or asks to go through, clear or unsubscribe notifications, even if they do not name the fork or the workflow.
---

# r-ryantm batch review

Batch reviews of open r-ryantm PRs, run by a nixpkgs-review-gha fork (`$FORK`, default `yzhou216/nixpkgs-review-gha`).  Its dispatcher (`batch-review.yml` on `main`, running `dispatch.py` from the orphan branch `batch-review`) does the GitHub work.  This skill picks the PRs, queues them in `state.json`, starts the dispatcher, checks results and triages the inbox.

## Hard rules

- **No approvals, merges, closes, hides or labels.**  Not even on superseded PRs.  `APPROVE = False` in `dispatch.py` enforces it; `nrgha.rs dispatch` refuses if that changed.  Approvals come back only on the user's explicit request.
- **Post only what the PR does not already show.**  A batch review posts no comment.  When a package fails to build and the PR does not list it as failing yet, `report.nu` on the fork's main names the system in a `failed on <system>` annotation, and the dispatcher reviews that system alone.  The follow-up posts its result only if such a new failure comes back.  A failure counts as listed when any nixpkgs-review result on the PR names the package as failing: r-ryantm's report in the description (x86_64-linux only), an earlier result comment or a review body.  Why: on 2026-11-30 a committer threatened to ask for a ban over results that repeated the failure r-ryantm had already reported (#595511), and said to run nixpkgs-review but post only results that add information.  Never turn result comments back on or loosen this check without the user's say.  `nrgha.rs dispatch` refuses to queue when `dispatch.py` posts batch results or when `report.nu` on main lost the check.
- **Systems.**  Only systems where CI lists rebuilds (the dispatcher reads the CI `comparison` artifact and falls back to `10.rebuild-*` labels).  Never x86_64-darwin (deprecated).  aarch64-darwin always `yes_sandbox_true`.  The user kept sandbox true over two maintainer requests (2026-11-04); do not propose false.
- **No `state.json` push while a dispatcher run is live.**  It commits its own copy every 30 min, so records get lost or conflict.
- **Tooling.**  `scripts/nrgha.rs` is a Rust cargo script (`cargo +nightly -Zscript`); its first run compiles it in about 30 s, later runs start at once.  Extend it for new checks instead of writing one-off code.  Never pipe code into `python3`: on the user's machine it is rustpython, whose REPL overwrites the user's history.
- **GitHub text.**  Nothing in a round posts text.  If the user asks for a reply, follow their reply style and show the text before posting.

## Setup

Source `scripts/env.sh` from this skill's directory.  It sets `$NRGHA` (the tool), `$S` (scripts), `$W` (work directory, `NRGHA_WORK`, default `/tmp/nrgha-batch`), `$FORK` (`NRGHA_FORK`) and `$NIXPKGS_REPO` (default `~/Projects/nixpkgs`, needs an `upstream` remote).  `$W/nixpkgs` is a detached worktree of that checkout at upstream master; `$W/fork` is a clone of the fork's `batch-review` branch.  `pipeline.sh` creates both when missing.  `$NRGHA` without arguments lists every command.

Dispatcher internals, `state.json` records, caps, pause and resume: [references/dispatcher.md](references/dispatcher.md).

## Round loop

"Keep going" means: inspect the previous round, triage, start the next round, wait, repeat.

1. **Status.**  `$NRGHA status`.  Shows workflow state, dispatcher runs, the batch review tally since the last queue commit, running reviews with age, each failed batch run with cause and suggested action, and the unread count.
   - Round done when the workflow is `disabled_manually` and no dispatcher run is live (it disables itself once the queue is empty and a final failure scan is clean).
   - Still live: report progress, triage, wait (step 6).
   - Failures: act only on the suggested action lines.  Build failures are handled by the dispatcher's single-system follow-up; a suggested `gh run rerun` applies to pre-2026-11-30 runs that still posted comments.  Details: [references/failures.md](references/failures.md).
2. **Collect.**  `bash "$S/pipeline.sh"` in the background, about 5 min, read-only on GitHub.  Ends with class counts and `to queue N, Linux-only by label M`.
   - Queued: class `review` (open, title parses as a bump, not superseded by an open PR, master not at the target, attribute on master, not draft, base master, at most 100 rebuilds, no conflict) with no result for the current head, either a nixpkgs-review-gha comment or a review dispatched by the fork at that head (class `reviewed by fork`, read from `state.json`).
   - Left out: heavy PRs, whose earlier batch run hit the 4-hour cap, the 6-hour limit, a lost runner or exit 143 at the same head.  They would fail again.
3. **Dispatch.**  `$NRGHA dispatch --dry-run`, then `$NRGHA dispatch`.  It refuses when the dispatcher is live, the safety lines in `dispatch.py` changed or `classified.json` is over 3 h old.  It commits `batch-review: queue the <ordinal> r-ryantm round` with the user's git identity, pushes, enables and dispatches the workflow, and prints the run id.  A dispatcher job can wait about 15 min for an ubuntu runner; do not dispatch again sooner.
4. **Verify.**  After a minute, `gh run list -R "$FORK" -w review.yml -L 5` shows new `review #N` runs.  Optionally check that a Linux-only PR got no Darwin job (`gh run view ID -R "$FORK" --json jobs`).
5. **Triage.**  Only failure follow-ups post now, so the inbox stays quiet; older comments may still resurface.  Rules and pitfalls: [references/triage.md](references/triage.md).
   1. `$NRGHA notif-scan` (read-only, writes `$W/notif.json`).  Read every LOOK thread's human lines.
   2. Keep unread only what needs the user.  Override the rest with `--clear KEY` or `--done KEY`.
   3. `$NRGHA notif-clear "$W/notif.json" [--keep KEY..] [--clear KEY..] [--done KEY..]` prints the plan; add `--apply` to act.
6. **Wait.**  A round takes about 5 to 6 h: the dispatcher chains runs, cancels reviews at 4 h, then disables itself.  Wait in a background command, and re-arm it if background commands have a time limit:
   ```sh
   until [ "$(gh api "repos/$FORK/actions/workflows/batch-review.yml" -q .state)" = disabled_manually ]; do sleep 300; done
   ```
   Then go back to step 1.

## Report

Short, one block per turn:

```
Round N finished and round N+1 is running.

**Round N result:** X failure reports posted, Y four-hour cancellations, Z failures (one line each: PR, cause, action).

**Round N+1 (dispatcher run ID):**
- A open r-ryantm PRs still have no result, B of those heavy, C queued (D Linux-only).
- State `<sha>`; reviews starting.

**Notifications:** K cleared; kept unread: #N (one-line reason).
```

## Notes between sessions

Routine round counts go in the reply only.  If the agent keeps persistent notes, record only what changes future rounds: a new failure mode, a rule or dispatcher change, a user decision, maintainer feedback.
