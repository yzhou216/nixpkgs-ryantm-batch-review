# SPDX-FileCopyrightText: 2026 Yiyu Zhou <yiyu@yiyuzhou.io>
#
# SPDX-License-Identifier: 0BSD OR CC0-1.0

# Shared settings for the batch review scripts.  Source it from bash.
#
# W is the work directory.  It holds a detached worktree of the user's
# nixpkgs checkout, a clone of the fork's batch-review branch and the JSON
# files of the current round.  FORK is the nixpkgs-review-gha fork that runs
# the batch.  NRGHA is the Rust script that does the work; its first run
# compiles it, later runs reuse the build.

export NRGHA_WORK=${NRGHA_WORK:-/tmp/nrgha-batch}
export W=$NRGHA_WORK
export NIXPKGS_REPO=${NIXPKGS_REPO:-$HOME/Projects/nixpkgs}
export NRGHA_FORK=${NRGHA_FORK:-yzhou216/nixpkgs-review-gha}
export FORK=$NRGHA_FORK
S=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
export S
export NRGHA=$S/nrgha.rs
mkdir -p "$W"
