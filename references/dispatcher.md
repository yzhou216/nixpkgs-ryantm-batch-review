<!--
SPDX-FileCopyrightText: 2026 Yiyu Zhou <yiyu@yiyuzhou.io>

SPDX-License-Identifier: 0BSD OR CC0-1.0
-->

# Batch dispatcher

## Where things live

- The fork (`$FORK`, default `yzhou216/nixpkgs-review-gha`) is a fork of Defelo/nixpkgs-review-gha.  `review.yml` reviews one PR and posts the result as `yzhou216` through the `GH_TOKEN` secret.  Cachix cache `yzhou216`.
- `main` has `.github/workflows/batch-review.yml` (`workflow_dispatch` inputs `limit` and `dry-run`, plus an hourly fallback cron).  Main may hold only files treefmt formats (no `.py`), and zizmor audits workflows: check with `nix build .#checks.x86_64-linux.fmt .#checks.x86_64-linux.zizmor`.  The daily self-update rebases main onto upstream, so main hashes change.
- Orphan branch `batch-review`: `dispatch.py`, `state.json`, `candidates.json`, `README.md`, `tests/`.  The README is the authoritative description; read it before changing behaviour.

## What a run does

- Each run lasts about 5 h, then dispatches the next run itself (crons fire late or not at all).  Scheduled runs exit while another run is active.
- Takes `requeue` records first, newest first.  Before each dispatch `check_pr` skips closed PRs, merge conflicts, PRs with a nixpkgs-review-gha result for the current head (whoever posted it) and PRs the fork is still reviewing.
- Systems: `review_systems` reads `rebuildsByPlatform` from the head's CI `comparison` artifact; without it, `10.rebuild-linux`/`10.rebuild-darwin` labels decide Linux versus Darwin.  A PR whose rebuilds are all on x86_64-darwin is skipped.  An expired CI evaluation gets `--eval local`.
- Caps: 36 jobs (one per system of each review), at most 8 Darwin reviews in flight (3 while Mac failures are recent), at most 10 reviews running over 90 min.  GitHub Pro gives 40 jobs but only 5 macOS jobs.  Reviews still running at 4 h are cancelled.
- Mac jobs that found no runner (US working hours, about 13:00 to 21:00 UTC) are re-run with backoff from 30 min to 4 h, 8 attempts, only if head and inputs are unchanged.  Other failures are recorded as `final` and not retried.
- State is committed every 30 min with pull-rebase.  Code pushes to the branch are fine while a run is live (the next run picks them up); `state.json` edits are not.
- When the queue is empty, nothing is running and a final failure scan is clean, it disables the workflow (`disabled_manually`).

## state.json records

Keyed by PR number as a string under `records`:

- `requeue`: `{status, title, head, previous_run_id?, extra_args?}`; written by `nrgha.rs dispatch`.
- `dispatched`: `{run_id, time, head, systems, on_success, final?}`; `final` holds the last failure message, which `nrgha.rs heavy` reads.
- `skipped`: `{reason}`, such as merge conflict or closed.

## Commands

- Pause: `gh workflow disable batch-review.yml -R "$FORK"` (running dispatcher stops within minutes).
- Resume: `gh workflow enable batch-review.yml -R "$FORK"` then `gh workflow run batch-review.yml -R "$FORK"`.
- Manual single review, comment only: `gh workflow run review.yml -R "$FORK" --ref main -f pr=N -f x86_64-linux=true -f aarch64-linux=true -f x86_64-darwin=no -f aarch64-darwin=yes_sandbox_true -f on-success=nothing`.  Pass the bare number; `pr=#N` fails (title `review ##N`).
- Dispatcher tests (stubs, never touch GitHub; the dispatcher itself is Python and needs CPython, not the local rustpython), from `$W/fork`: `PATH=/nonexistent "$(nix build --no-link --print-out-paths nixpkgs#python3)/bin/python3" -I tests/test_rerun.py .`, likewise `test_pure.py`, `test_run.py`, `test_scan.py`.

## Known oddities

- Two jobless batch-review runs from 2026-10-22 (39724098434) and 2026-10-25 (40156239544) show as queued forever.  They block nothing; `nrgha.rs` ignores runs older than 8 h.
- A dispatch right after `gh workflow enable` once stuck queued with no jobs.  If no job starts within about 15 min, dispatch again; a second dispatch while the first is merely waiting for a runner only queues behind it.
- Runs the dispatcher starts show `github-actions[bot]` as actor; `nrgha.rs status` uses that to tell batch runs from manual ones by other sessions.
- The push goes over HTTPS with the gh token, which works for `batch-review` because it holds no workflow files.
