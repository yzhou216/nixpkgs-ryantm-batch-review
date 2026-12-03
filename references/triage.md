<!--
SPDX-FileCopyrightText: 2026 Yiyu Zhou <yiyu@yiyuzhou.io>

SPDX-License-Identifier: 0BSD OR CC0-1.0
-->

# Notification triage

Goal: unread count near zero, with only threads that need the user left unread.  The user judges the inbox by its unread count (`notifications?all=false`); REST `all=true` also lists done threads.

## Actions

- **CLEAR**: GraphQL `updateSubscription(state: UNSUBSCRIBED)` on the PR or issue, then `DELETE notifications/threads/ID` (mark done).
- **DONE**: mark done only, stay subscribed.  For manual subscriptions (reason `manual` or `subscribed`), the user's own open PRs, and commit, release or discussion threads.
- **KEEP**: untouched, stays unread.

## Keep unread

- Pending review request on an open PR where the user is still requested.
- A question or request aimed at the user, including replies to their review results: "why does nixpkgs-review run automatically?", "please rerun after the sandbox fix", "help reading the Darwin result".
- The user's own PRs with human activity that asks something: change requests, maintainer questions, backport requests after a branch-off.
- Mentions that ask for something.  A mention that only thanks the user, or an old comment resurfacing, needs nothing.
- Threads the user deferred and has not handled yet (see the user's notes, if any).

## Clear

- r-ryantm bumps that the batch's result comments re-subscribed, open or merged, where nobody addresses the user.
- Other people's discussion, approvals, nixpkgs-review results and merge-bot commands.
- Merged or closed PRs with nothing left for the user, including settled review requests.

## Pitfalls

- Key threads by API path, `OWNER/REPO/pulls/N` or `OWNER/REPO/issues/N`.  Bare numbers collide across repositories, and pulls versus issues matters: a wrong path once unsubscribed a PR instead of the issue the user meant to keep.
- Never post, hide, review or re-run anything during triage.  Triage changes only subscriptions and read state.
- When a follow-up is scheduled, mark its thread done right away, not after the result arrives (the user insisted, 2026-10-24).  The result comment brings the thread back later; that is expected.
- The GraphQL unsubscription and marking done need the `notifications` token scope.  Without it, `notif-clear` unsubscribes through REST (`PUT notifications/threads/ID/subscription` with `ignored=true`, which GitHub records as UNSUBSCRIBED; it reads the state back and stops otherwise) and marks threads read, which empties the unread count but leaves them in the inbox.  `gh auth refresh -h github.com -s notifications` restores the scope.  Send one mutation per request; batched mutations failed.
- Threads that changed after the scan are skipped by `notif-clear`; rescan and decide again.
