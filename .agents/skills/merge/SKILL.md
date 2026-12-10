---
name: merge
description: >-
  Land completed changes in the royalcat/inference-router repository by
  committing them, running the project's full verification gates, and pushing
  the result directly to origin/master. Use only when the user has explicitly
  requested merging or landing a change; never invoke this for review,
  preparation, passing checks, or skill installation.
disable-model-invocation: true
metadata:
  delta-action: land
---

# Merge changes into `master`

Carry out the requested merge end to end: commit the change, verify it, push it
to `origin/master`, and confirm the result. An explicit merge request
(including `/merge`) is sufficient authorization; do not stop to ask whether
the change should be merged. Stop only for the blockers in "Stop conditions".

## Destination

- Repository: `royalcat/inference-router`.
- Default branch: `master`.
- The project lands changes as linear commits on `master`: it has no pull
  requests, no branch protection, and no pre-merge CI. The only workflow
  (`.github/workflows/docker-image.yaml`) runs after a push to `master` (or a
  version tag) and publishes the multi-arch image.
- Landing therefore means a fast-forward push to `origin/master`, not a pull
  request or a merge commit.
- Work from the top of the current worktree:
  `cd "$(git rev-parse --show-toplevel)"`.
- Use non-interactive commands only: `git commit -m`, `GIT_EDITOR=true` for
  rebase continuation, no `git rebase -i`, no pager, no force-push.

## 1. Preflight

1. Confirm the remote and destination:
   - `git remote get-url origin` must be
     `https://github.com/royalcat/inference-router.git` or
     `git@github.com:royalcat/inference-router.git`.
   - `gh auth status` must succeed. If `gh` cannot authenticate, stop before
     pushing: the destination and CI state cannot be verified.
   - `gh api repos/royalcat/inference-router --jq .default_branch` must print
     `master`. If it does not, stop: the destination changed.
   - `gh api repos/royalcat/inference-router/branches/master/protection` must
     fail with HTTP 404 ("Branch not protected"). If it returns a protection
     object, stop and report: the local-gate workflow no longer matches the
     repository rules, and this skill must not bypass required checks.
   - `git fetch origin master`
2. Confirm Git identity: `git config user.name` and `git config user.email`
   must both be non-empty. If not, stop and report.
3. Establish the change:
   - `git --no-optional-locks status --porcelain=v1`
   - `git diff` and `git diff --cached`
   - `git log --oneline origin/master..HEAD`
   - If HEAD is detached, create a local branch before committing:
     `git switch -c land/<short-slug>`.
   - If HEAD is already an ancestor of `origin/master` and the worktree is
     clean, there is nothing to merge. Report that and stop.
   - Verify every commit in `origin/master..HEAD` belongs to the requested
     change. If unrelated commits are present, stop and ask which commits to
     land.
   - Commit only files that belong to the requested change. If unrelated edits
     are mixed into the same files and cannot be separated safely, stop.
4. Never stage or commit `.env`, `*.db`, `*.db-shm`, `*.db-wal`, `/data`,
   `/tmp`, `target/`, or secrets. Leave untracked `.agents/` skill files alone
   unless the user explicitly asked to commit the skill.

## 2. Commit the change

1. Stage explicit paths only; do not use `git add -A` or `git add .`:
   `git add -- <paths>`.
2. Commit with an English, imperative, sentence-case subject and no trailing
   period, matching recent history (`git log --oneline -10`):
   `git commit -m "<subject>"` and, when useful,
   `-m "<what changed and why>"`.
3. Do not amend, squash, or rewrite commits that are already part of the
   change. Add new commits for new work.
4. After committing, confirm the intended tree is clean:
   `git --no-optional-locks status --porcelain=v1` should show no staged or
   modified files, apart from allowed untracked `.agents/`.

## 3. Rebase onto the latest `master`

1. `git fetch origin master`
2. `git rebase origin/master`
3. Resolve conflicts automatically only when the intended combined result is
   clear: read both sides, preserve each side's intent, and stage the result
   with `git add -- <paths>`, then `GIT_EDITOR=true git rebase --continue`.
4. If a conflict is genuinely ambiguous, abort the rebase
   (`git rebase --abort`), leave the worktree as it was, and report that the
   change was not merged.
5. Recheck the diff after rebasing. The rebased tree, not an earlier tree, is
   what the gates and the push must cover.

## 4. Run the required gates

Run these against the final rebased tree, in order. Because no CI runs before a
merge, these local gates are the required pre-merge verification: all of them
must pass on the exact commit being pushed. A skipped, timed-out, or unrun gate
counts as a failure.

1. `make db-up` (Postgres on `localhost:55432`, service `postgres`). Wait until
   it is ready:
   `docker compose exec -T postgres pg_isready -U inference -d inference`
   (retry for up to about 60 seconds). If Docker or Postgres is unavailable,
   stop and report; do not merge unverified.
2. `make check`
3. `cargo fmt --all --check`
4. `make clippy`
5. `make test`
6. `make test-turso`

Notes:

- These are the repository's full gates: `Makefile` targets `check` (lines
  5-6), `test` (8-9), `clippy` (14-15), `db-up` (17-18) and `test-turso`
  (35-37); `cargo fmt --all --check` is the formatting gate listed in
  `AGENTS.md` under "Build, test, deploy" and in `README.md` under
  "Development".
- `make test` uses `DATABASE_URL`, defaulting to
  `postgres://inference:inference@localhost:55432/inference`; do not override a
  configured `DATABASE_URL`.
- `$CARGO_TARGET_DIR` may be a shared cache. Do not assume or hardcode
  `./target`.
- Run each gate to completion with a generous timeout; a timeout is a failure.
- Leave Postgres running afterwards; another process may be using it. Do not
  run `make db-down`.
- If a gate fails because of the change, fix it in scope, commit the fix, and
  rerun the failed gate and any gate affected by the fix. Do not push until
  every gate passes on the exact commit being pushed.
- If the gates modify tracked files (for example `Cargo.lock`), inspect the
  change. Commit it only if it is a legitimate part of this change, then rerun
  the gates.

## 5. Push

1. Record the commit: `SHA=$(git rev-parse HEAD)`.
2. Push without force:
   `GIT_TERMINAL_PROMPT=0 git push origin HEAD:master`.
3. If the push is rejected as non-fast-forward, fetch, rebase, and re-run
   section 4, then retry the push once.
4. If the HTTPS push cannot authenticate, retry once over SSH:
   `GIT_TERMINAL_PROMPT=0 git push git@github.com:royalcat/inference-router.git HEAD:master`.
   If that also fails, stop and report that the change was not merged.
5. Never use `--force`, `--force-with-lease`, or any command that rewrites
   published history.

## 6. Verify the merge

1. `git fetch origin master`
2. `test "$(git rev-parse origin/master)" = "$SHA"` must succeed.
3. `git log -1 --format='%H %s' origin/master` must show the merged commit.
4. `git --no-optional-locks status --porcelain=v1` must be clean apart from
   allowed untracked `.agents/`.
5. If `origin/master` does not match `$SHA`, do not force anything. Report the
   actual state and stop.

## 7. Check the post-push Docker workflow

The push triggers `.github/workflows/docker-image.yaml` only when the changed
paths match its filters: `.github/workflows/docker-image.yaml`,
`.dockerignore`, `Cargo.lock`, `Cargo.toml`, `Dockerfile`, `crates/**`, or
`rust-toolchain.toml`.

1. List the changed paths for the pushed commit and decide whether the filter
   applies.
2. If it applies, poll for the run (give GitHub up to about two minutes):
   `gh run list --workflow docker-image.yaml --commit "$SHA" --limit 1 --json databaseId,headSha,status,conclusion,url`
3. If no run appears, report that CI did not trigger and the image build is
   unverified. Do not claim it passed.
4. If a run appears, wait for it with
   `gh run view <databaseId> --json status,conclusion,url` in a loop (about
   every 30 seconds, up to 45 minutes).
5. On `conclusion: success`, report the run URL. On failure, cancellation, or
   timeout, report that the commit is merged but the image build did not
   succeed, with the run URL. Do not revert, rewrite, or delete anything
   without an explicit instruction.

## 8. Report

When the push and verification succeed, state:

- the merged commit SHA and subject;
- the destination, `origin/master`;
- the gates that passed;
- the Docker workflow result, or why it did not trigger;
- any conflicts resolved during the rebase;
- that a separate checkout at `~/projects/inference-router`, if present, is
  behind and needs `git pull --ff-only`; never update that checkout here.

If any step fails, say explicitly that the change was **not merged**, name the
failing step and its output, and leave the commits in the current worktree.

## Stop conditions

Stop and report instead of pushing when:

- the default branch is no longer `master`, or `master` is protected or has
  required checks;
- the Git identity is missing;
- unrelated or ambiguous changes are present;
- a gate fails and cannot be fixed in scope;
- a rebase conflict is ambiguous;
- the push is rejected twice or cannot authenticate;
- the push would overwrite someone else's commits.

Never bypass a failing check, change branch protection or repository settings,
create a version tag, bump versions, open a pull request, or commit secrets as
part of this workflow.
