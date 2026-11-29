<!--
SPDX-FileCopyrightText: 2026 Yiyu Zhou <yiyu@yiyuzhou.io>

SPDX-License-Identifier: 0BSD OR CC0-1.0
-->

# Failed and odd review runs

Judge a review by its comment, not the run conclusion.  A run with conclusion `success` and a ❌ comment is a normal result (packages failed); nothing to do.

`nrgha.rs status` classifies failed batch runs from job annotations.  The table explains each cause.

| Sign | Cause | Action |
| --- | --- | --- |
| conclusion `cancelled` near 4 h | dispatcher `MAX_RUNTIME` cut | none; heavy at that head next round |
| `exceeded the maximum execution time` | GitHub 6-hour job limit | none; heavy |
| `exit code 143` | job killed (memory or time) | none; heavy |
| `was not acquired by Runner` (Darwin) | macOS runner shortage | none; dispatcher retries with backoff |
| `shutdown signal` | GitHub took the runner away | rerun failed jobs once |
| `lost communication`, failed job ran under 60 min | runner loss | rerun failed jobs once |
| `lost communication`, failed job ran over 60 min | big build exhausted disk or memory | none; heavy |
| same runner loss on attempt 2 | repeat | none; heavy |
| only the `report` job failed (codeload timeout) | result built, not posted | rerun failed jobs |
| review job failed, report skipped, no infra annotation | the build broke the job (nixpkgs-review 180-min timeout, eccodes symlink errors) | none; no comment is posted |
| `Timeout exceeded: No evaluation seems to be available on GitHub` | CI evaluation expired | none; dispatcher uses `--eval local` |
| title `review ##N` | manual run with `pr=#N`, not a batch record | ignore |

## Rerun rules

- Command: `gh run rerun RUN_ID --failed -R "$FORK"`.  It keeps the passing systems and reuses the prepare job's PR JSON (same merge commit), then the report posts one comment.
- Only when: PR open, no result for the current head, head commit older than the run (`nrgha.rs status` checks all three), and the run was comment-only.  Batch runs are comment-only since 2026-11-11; never rerun an older approve-mode run, since a rerun keeps its approval.
- Do not grep full job logs to classify: they reach millions of lines, and words like "shutdown" appear in build output.  Annotations are enough.

## Darwin results that are not package bugs

- `specifies a sandbox profile, but this is only allowed when 'sandbox' is 'relaxed'`: the package pulls in Qt 5, whose `qtbase` sets `propagatedSandboxProfile` on Darwin.  Not fixable package-side and sandbox stays true.  If a maintainer asks, a Linux-only review at the head is the fallback, with the user's approval (done for musescore-evolution #584983).
- Maintainers sometimes dismiss sandboxed Darwin failures (ghidra-delinker, swift-certificates, libtoxcore).  Leave them; the user chose to keep sandbox true.
