#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Yiyu Zhou <yiyu@yiyuzhou.io>
#
# SPDX-License-Identifier: 0BSD OR CC0-1.0

# Collect and classify open r-ryantm PRs for the next round.
#
# Read-only on GitHub.  It refreshes the nixpkgs worktree to upstream master,
# fetches every open PR and the details of r-ryantm's, evaluates versions on
# master, resets the fork clone to origin/batch-review, then classifies and
# prints the counts of the round.  Takes about five minutes; run it in the
# background.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/env.sh"
cd "$W"

# Work directory pieces, recreated when /tmp was cleaned
if [ ! -e nixpkgs/.git ]; then
	git -C "$NIXPKGS_REPO" worktree prune
	git -C "$NIXPKGS_REPO" fetch -q upstream master:refs/remotes/upstream/master
	git -C "$NIXPKGS_REPO" worktree add -q --detach "$W/nixpkgs" upstream/master
fi
# Age-based /tmp cleaning can delete old files inside the clone, such as
# .git/config, which leaves it without a remote.  Move such a clone aside.
if [ -d fork ] && ! git -C fork remote get-url origin >/dev/null 2>&1; then
	mv fork "fork.broken.$(date +%s)"
fi
if [ ! -d fork/.git ]; then
	git clone -q --single-branch -b batch-review "https://github.com/$FORK.git" fork
fi

echo "== nixpkgs master"
git -C "$NIXPKGS_REPO" fetch -q upstream master:refs/remotes/upstream/master
# -f restores tracked files that /tmp cleaning deleted
git -C nixpkgs checkout -q -f --detach upstream/master
git -C nixpkgs log -1 --format='%h %s'

echo "== open PRs"
"$NRGHA" open-prs open_prs.json 2>open_prs.log
"$NRGHA" attrs open_prs.json attrs.json

echo "== versions on master"
nix-instantiate --eval --strict --json "$S/versions.nix" \
	--arg path "$W/nixpkgs" --arg attrsFile "$W/attrs.json" --argstr system x86_64-linux \
	>versions_x86_64-linux.json 2>versions_x86_64-linux.err

echo "== r-ryantm details"
"$NRGHA" details open_prs.json details.json 2>details.log

echo "== fork state"
git -C fork fetch -q origin batch-review
git -C fork reset -q --hard origin/batch-review
git -C fork log -1 --format='%h %s'

echo "== classes"
"$NRGHA" classify "$W" | tee classify.log
"$NRGHA" heavy fork/state.json classified.json heavy_same.json
"$NRGHA" summary "$W"
