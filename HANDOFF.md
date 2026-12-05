# HANDOFF: merge ci/security-hardening into main, update yanked pin-project-lite

**Branch:** `main` (local, not pushed). `origin/ci/security-hardening` is kept, unchanged at `f303a124`.
**Commits:** merge `78023c12` (`Merge branch 'ci/security-hardening'`, `--no-ff`), lockfile `89fcc3a1`, then the docs commit with this file (`git log -1`).

## Goal
Owner-approved housekeeping (2026-12-05), not GUI work:
1. Merge `origin/ci/security-hardening` (SECURITY.md + README link, `.github/dependabot.yml`, the `SONAR_CI_ANALYSIS` gate in `sonarcloud.yml`) into local `main` with a merge commit.
2. Update the yanked `pin-project-lite` in `Cargo.lock`. rust-ci's deny job failed on `af1c7e94` with `error[yanked]`.

## Done
- Pre-checks: the tracked tree was clean. Local `main` = `origin/main` = `af1c7e94`, and `origin/ci/security-hardening` (`f303a124`) is based on it. No fetch was needed.
- `git merge --no-ff origin/ci/security-hardening` merged without conflicts: 4 files, +99/−5. The parents are `af1c7e94` and `f303a124`.
- `cargo update -p pin-project-lite`: **0.2.17 → 0.2.19**. The `Cargo.lock` diff is only that package's version and checksum lines (+2/−2). No other crate moved.

## Decisions
- No other dependency changed, and `deny.toml` was not edited.
- The CodeQL false positives (#1, #11–15) were left alone, as briefed.

## Open questions
- **Dependabot `zip` alerts** (critical/high/medium) are open. `zip` was deliberately not updated in this session. It needs its own change, with `cargo deny check` and tests afterwards.
- Carried over: rename the "Advanced" section inside the Engine dialog? Should Advanced add a protocol switch on the setup screen? Also a tension measure, the threshold for AI drowsiness, remembered stack vs a later custom-protocol edit, and `rfd`.
- Push: local `main` is ahead of `origin/main` (the merge, the lockfile commit and this docs commit). Pushing is the owner's call.

## Verify
Run on 2026-12-05 at `89fcc3a1`:
```sh
git log --oneline -3 main                  # 89fcc3a1 chore(deps), 78023c12 merge, af1c7e94 ...
git show --stat 89fcc3a1                   # Cargo.lock only, +2/-2
cargo deny check advisories                # advisories ok (cargo-deny 0.20.2)
cargo deny check                           # advisories ok, bans ok, licenses ok, sources ok
cargo check --workspace                    # passed
```
Not run, as briefed: clippy, tests and wasm. The merged branch only touches docs and `.github/`, and the lockfile bump is a patch release.

## Next step
1. The owner pushes `main` when ready, then checks that the rust-ci deny job is green and that `sonarcloud.yml` behaves as intended with the `SONAR_CI_ANALYSIS` variable.
2. Follow up on the Dependabot `zip` alerts in a separate, owner-approved change.
3. Continue GUI work on `main`: screenshots of the setup screen in both modes, then the open questions, then stage 2 (wire `EngineSettings` and `ChimeSettings` into the engine and mixer).
