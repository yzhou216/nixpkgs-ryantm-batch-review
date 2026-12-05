<!--
SPDX-FileCopyrightText: 2026 Yiyu Zhou <yiyu@yiyuzhou.io>

SPDX-License-Identifier: 0BSD OR CC0-1.0
-->

# Failed and odd review runs

Batch reviews are silent since 2026-11-30.  A run with conclusion `success` and no comment is a normal result.  A run with conclusion `failure` and a `failed on <system>` annotation means a package failed to build on that system that the PR does not list as failing yet; the dispatcher then reviews that system alone, and the follow-up posts a comment only if such a new failure comes back.  A `known failures on <system>` annotation means every failure there is already listed, usually in r-ryantm's own report, so nothing gets posted.  Runs from before that date still post their result comment, so judge those by their comment.

`nrgha.rs status` classifies failed batch runs from job annotations.  The table explains each cause.

| Sign | Cause | Action |
| --- | --- | --- |
| conclusion `cancelled` near 4 h | dispatcher `MAX_RUNTIME` cut | none; heavy at that head next round |
| `exceeded the maximum execution time` | GitHub 6-hour job limit | none; heavy |
| `exit code 143` | job killed (memory or time) | none; heavy |
| `was not acquired by Runner` (Darwin) | macOS runner shortage | none; dispatcher retries with backoff |
| `shutdown signal` | GitHub took the runner away | none; dispatcher retries it |
| review job failed in step `setup nix` or `setup nu`, usually `exit code 2` | runner setup broke before nixpkgs-review, such as `nothing-but-nix` getting an error page instead of `rmz` from GitHub releases | none; dispatcher re-runs the failed jobs, and once it gives up the next round queues the PR again.  Round 49 (2026-12-01) predates this: its 14 such PRs (595789 595821 595832 595833 595882 595893 595900 595910 595923 595926 595929 595941 595944 595977) carry a plain `exit code 2` final, so pass the still-open ones to `$NRGHA dispatch N...` |
| `lost communication`, failed job ran under 60 min | runner loss | none; dispatcher retries it |
| `lost communication`, failed job ran over 60 min | big build exhausted disk or memory | none; heavy |
| same runner loss on attempt 2 | repeat | none; heavy |
| report job failed with `failed on <system>` | a package failed to build that the PR does not list | none; the dispatcher reviews the system alone and posts only if a new failure comes back |
| report job failed with only `known failures on <system>` | every failure is already listed on the PR | none; nothing is posted |
| report job failed with `could not read the pull request` | GitHub API error while comparing failures | none; nothing was posted |
| only the `report` job failed without such an annotation | older result built, not posted (codeload timeout) | rerun failed jobs only if the comment is wanted |
| review job failed, report skipped, no infra annotation | the build broke the job (nixpkgs-review 180-min timeout, eccodes symlink errors) | none; no comment is posted |
| `Timeout exceeded: No evaluation seems to be available on GitHub` | CI evaluation expired | none; dispatcher uses `--eval local` |
| title `review ##N` | manual run with `pr=#N`, not a batch record | ignore |

## Rerun rules

- Command: `gh run rerun RUN_ID --failed -R "$FORK"`.  It keeps the passing systems and reuses the prepare job's PR JSON (same merge commit), then the report posts one comment on runs from before 2026-11-30.  A silent batch run posts nothing when re-run, so this is not how results are reported now.
- Only when: PR open, no result for the current head, head commit older than the run (`nrgha.rs status` checks all three), and the run was comment-only.  Batch runs are comment-only and silent since 2026-11-30; never rerun an older approve-mode run, since a rerun keeps its approval.
- Do not grep full job logs to classify: they reach millions of lines, and words like "shutdown" appear in build output.  Annotations are enough.

## Darwin results that are not package bugs

- `specifies a sandbox profile, but this is only allowed when 'sandbox' is 'relaxed'`: the package or a dependency sets `sandboxProfile` or `propagatedSandboxProfile` on Darwin, as Qt 5's `qtbase`, wrkflw and openroad do.  Not fixable package-side and sandbox stays true.  Nix also stops every other build of the run when it refuses such a derivation, so packages still waiting or building show up as failed.  On 2026-12-04 that produced the 12-package docker-compose post (#597335, from wrkflw) and the 6-package cimg post (#597372, from openroad).  Since commit `review: treat packages that need a relaxed sandbox as unsupported` on the fork's main, `drv-build-support.nix` lists such packages as `not supported on this runner`, and `review.nu` builds the remaining failed packages again to keep only the real failures.  If a maintainer asks, a Linux-only review at the head is the fallback, with the user's approval (done for musescore-evolution #584983).
- `bind: operation not permitted` in a test: the package needs `__darwinAllowLocalNetworking = true`.  This is a real failure for anyone with a sandbox on Darwin, so the result is worth posting (matterircd #597301).
- Maintainers sometimes dismiss sandboxed Darwin failures (ghidra-delinker, swift-certificates, libtoxcore).  Leave them; the user chose to keep sandbox true.
