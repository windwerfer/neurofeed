# HANDOFF: merge feedback-compact into main, least-privilege CI permissions

**Branch:** `main` (local, not pushed). `feedback-compact` is kept, unchanged at `6762b0cf`.
**Commits:** merge `6376db5f` (`Merge branch 'feedback-compact'`, `--no-ff`), CI `bea83511`, then the docs commit with this file (`git log -1`).

## Goal
Owner-approved housekeeping (2026-12-05), not GUI work:
1. Merge the local `feedback-compact` branch (stage 1c compact setup plus the "Advanced" toggle) into local `main`.
2. Add explicit least-privilege `permissions:` to the workflows that had none, so code scanning stops flagging them.

## Done
- Pre-checks: the tracked tree was clean (only the untracked `.devcontainer-bcachefs/`, which stays untracked). Local `main` = `origin/main` = `60772392`. `main` was an ancestor of `feedback-compact`. No fetch was needed.
- Merged with `git merge --no-ff feedback-compact` and got no conflicts: 32 files, +2980/−889.
- Added a workflow-level `permissions: contents: read` block (in the style of `release.yml`/`codeql.yml`) to `android.yml`, `_android-apk.yml`, `repro-android.yml` and `rust-ci.yml`. No other workflow and no job steps changed.

## Decisions
- No job got more than `contents: read`. Every job only checks out, builds, runs cargo-deny, and uploads or downloads Actions artifacts. The artifact actions use the Actions runtime token, not `GITHUB_TOKEN` scopes.
- `_android-apk.yml` (reusable) declares `contents: read`. Both of its callers grant at least that: `release.yml` at the workflow level and `repro-android.yml` now. The release upload in `release.yml` stays in its own `contents: write` jobs, which this change did not touch.
- The CodeQL false positives (#1, #11–15) were left alone, as briefed.

## Open questions
- From the previous session (Advanced toggle): rename the "Advanced" section inside the Engine dialog? Should Advanced add a protocol switch on the setup screen? Carried over from stage 1c: a tension measure, the threshold for AI drowsiness, remembered stack vs a later custom-protocol edit, `rfd`.
- Push: local `main` is ahead of `origin/main` (the feedback-compact commits, the merge, the CI commit and this docs commit). Pushing is the owner's call.

## Verify
Run on 2026-12-05 at `bea83511`:
```sh
git log --oneline -3 main          # bea83511 ci, 6376db5f merge, ...
uv run --no-project --with pyyaml python -I -c 'import yaml; [print(f, yaml.safe_load(open(".github/workflows/"+f))["permissions"]) for f in ["android.yml","_android-apk.yml","repro-android.yml","rust-ci.yml"]]'
cargo check --workspace            # passed
```
Not run: clippy, tests, wasm and `actionlint` (not installed). The merged code was fully gated on `feedback-compact` at `69a49e4c` (see the devlog). The merge had no conflicts, so `main` has the same tree plus the workflow edits. The workflows themselves only get checked once they run on GitHub after a push.

## Next step
1. The owner pushes `main` when ready, then checks that rust-ci, android and (manually) repro-android still pass with the read-only token.
2. Continue GUI work on `main` (no new feature branch): screenshots of the setup screen in both modes, then the open questions, then stage 2 (wire `EngineSettings` and `ChimeSettings` into the engine and mixer).
