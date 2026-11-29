<!--
SPDX-FileCopyrightText: 2026 Yiyu Zhou <yiyu@yiyuzhou.io>

SPDX-License-Identifier: 0BSD OR CC0-1.0
-->

# nixpkgs-ryantm-batch-review

Skill that lets LLM agents run comment-only
[nixpkgs-review-gha](https://github.com/Defelo/nixpkgs-review-gha) batch
rounds over open r-ryantm pull requests in Nixpkgs, and triage the GitHub
notifications those reviews bring

[SKILL.md](SKILL.md) holds the instructions, `references/` notes on the
dispatcher, failed runs and triage, and `scripts/` the tooling: `nrgha.rs`, a
Rust cargo script that collects and classifies pull requests, queues rounds,
reports status and triages notifications, and `pipeline.sh`, which collects
one round.

## Setup

Clone this repository into the agent's skills directory:

```sh
gh repo clone yzhou216/nixpkgs-ryantm-batch-review <skills-dir>/nixpkgs-ryantm-batch-review -- --depth 1
```

- The batch runs on a nixpkgs-review-gha fork with the batch dispatcher on
  its `batch-review` branch, `yzhou216/nixpkgs-review-gha` by default; set
  `NRGHA_FORK` to its `owner/name` to use another.
- `gh` needs the `repo`, `workflow` and `notifications` scopes.
- The scripts need nightly cargo through rustup (`cargo +nightly -Zscript`),
  Nix, and a nixpkgs checkout with an `upstream` remote, by default
  `~/Projects/nixpkgs` (`NIXPKGS_REPO`).
- Agents without skill support can read `AGENTS.md`.  Run `git pull` in the
  clone to update the skill.

## License

Licensed under `0BSD OR CC0-1.0`
