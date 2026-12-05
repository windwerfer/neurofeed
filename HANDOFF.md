# HANDOFF: Dependabot `zip` alerts (blocked, NEED_MANAGER)

**Branch:** `main`. At the start, local `main` = `origin/main` = `de811850` and the tree was clean.
**Commits:** only this docs commit (`git log -1`). `Cargo.lock`, `Cargo.toml`, `deny.toml` and the code are **unchanged**.

## Goal
Owner-approved (2026-12-05): resolve Dependabot alerts #1 (critical, GHSA-m665-v7pm-7grj, zip <= 9.0.4), #2 (high, GHSA-q7v9-x93c-xqv3, zip 1.3.0 to <9.0.0) and #3 (medium, GHSA-8hxf-qr8p-62x4, zip 0.6.0 to <9.0.0) by the least invasive route.

## Findings (checked 2026-12-05)
`Cargo.lock` has zip **0.6.6**, **2.6.1** and **9.7.0**.

- **zip 9.7.0** comes only from `candle-core 0.11.1`. It is outside all three advisory ranges (fixed in 9.0.5 and 9.0.0), so it is fine.
- **zip 0.6.6** chain: `npyz 0.8.4` (feature `npz` = `dep:zip`, zip `^0.6` default features, so `aes-crypto` is on) ← `rlx-mlx-io 0.2.19` (needs `npyz` with features `["npz","half"]`, not optional) ← used non-optionally by vendored `rlx-cpu 0.2.19`, `rlx-pkg 0.2.19` and `rlx-runtime 0.2.19` (feature `model-io`) ← `rlx 0.2.19` ← `nf-ai` (`reve` feature, on by default) and `reve-rs`.
- **zip 2.6.1** chain: `rlx-dduf 0.2.19` and `rlx-pkg 0.2.19` (both `zip = "2"`, `deflate`, no default features) ← `rlx-runtime` feature `model-io` ← `rlx 0.2.19`. rlx sets `rlx-runtime` features `["model-io"]` **unconditionally** in its manifest, so there is no feature to switch it off.
- Targets: `nf-ai` is a native-only dependency of `neurofeed-egui` (`cfg(not(wasm32))`) and of `neurofeed-cli`, so both old zips ship in the desktop, CLI and Android builds, but not in the web build. The dev/build edges add nothing new.
- **No upstream fix exists:**
  - `rlx`, `rlx-runtime`, `rlx-pkg`, `rlx-dduf`, `rlx-mlx-io` and `rlx-cpu`: 0.2.19 is the latest on crates.io (`cargo info` / `cargo search`).
  - `npyz`: the latest is 0.9.1, which **still depends on zip `^0.6`** (sparse index). It is also semver-incompatible with the `npyz = "0.8"` that rlx-mlx-io asks for.

  So route (a), a targeted `cargo update`, is impossible. Route (b), dropping a feature, is impossible too: `npz` is required by rlx-mlx-io, and `model-io` is forced by rlx. Removing either old zip needs patches or forks of upstream crates, so route (c) applies and nothing was changed.

## Reachability (facts from the code)
- Our only rlx entry point is `crates/nf-ai/src/reve.rs:20`, `reve_rs::ReveEncoder::load(config.json, model.safetensors, Cpu)`. reve-rs (`src/rlx/weights.rs:22`) reads weights with `std::fs::read` plus the `safetensors` crate. It does not go through rlx-pkg, rlx-dduf or the npz reader.
- No workspace code references `rlx_pkg`, `rlx_dduf`, `rlx_mlx_io`, `npyz`, `ZipArchive`, `.npz` or `.dduf` (grep over `crates/` and `apps/`).
- Inside the rlx chain, zip is used only in `rlx-dduf/src/lib.rs`, `rlx-pkg/src/{store_zip,package,write}.rs` and `rlx-mlx-io/src/npz.rs`. They call only `ZipArchive::new`, `by_index` and `by_name`. None of them calls `extract()`, AES/`*_decrypt` or `ZipStreamReader`.
- The only network download is the CBraMod `pretrained_weights.pth` from Hugging Face (`nf-types/src/lib.rs:403`). candle-core's pickle loader (`candle-core/src/pickle.rs:677`) opens it with **zip 9.7.0**, which is patched. REVE is gated: the user imports `model.safetensors` + `config.json`, and no zip is involved.
- Conclusion: the vulnerable zip 0.6.6 and 2.6.1 code is linked into native builds, but **no code path in the app or CLI reaches it**. This holds for user-imported and downloaded files alike. The existing `deny.toml` ignores (RUSTSEC-2026-0367/0368/0369/0429/0545/0548) stay valid and are still needed.

## Verify (run 2026-12-05 at `de811850`, nothing changed)
```sh
cargo tree -i zip@0.6.6 -e all --target all --offline   # npyz 0.8.4 <- rlx-mlx-io <- rlx-cpu(vendored)/rlx-pkg/rlx-runtime <- rlx <- nf-ai
cargo tree -i zip@2.6.1 -e all --target all --offline   # rlx-dduf/rlx-pkg <- rlx-runtime[model-io] <- rlx <- nf-ai
cargo deny check advisories                             # advisories ok
cargo info rlx / npyz@0.9.1                             # rlx 0.2.19 latest; npyz 0.9.1 still zip ^0.6
```
Not run: check, test, clippy and wasm, because no files other than this one changed.

## NEED_MANAGER
**Question:** zip 0.6.6 and 2.6.1 cannot be removed without patching upstream crates. Which way do we go?

| Option | Effort | Risk |
|---|---|---|
| 1. **Dismiss** alerts #1–#3 in GitHub as "Vulnerable code not used". Reason: zip 0.6.6/2.6.1 are reached only via rlx 0.2.19 model-io/npz loaders that NeuroFeed never calls; REVE loads safetensors directly; the downloaded CBraMod .pth is opened by candle with zip 9.7.0. Keep the deny.toml ignores. | minutes | low; reopen when rlx updates |
| 2. Upstream: ask MIT-RLX/rlx to move rlx-dduf/rlx-pkg to zip >= 9 and make `model-io` optional in `rlx`, and ExpHP/npyz to move to zip >= 9 (or rlx-mlx-io to drop npyz/npz). Then `cargo update`. | an issue or PR, then waiting | none for us; the timing is out of our control |
| 3. Fork or vendor rlx-dduf, rlx-pkg and rlx-mlx-io (plus npyz or an npz rewrite) onto zip 9 via `[patch.crates-io]`, like `vendor/rlx-cpu-0.2.19`. | about 0.5–1 day, plus upkeep on every rlx bump | medium: zip 2→9 API churn, more forked code, more deny exceptions |
| 4. Drop the `reve` feature (REVE base model) from the default build. | small | product loss; owner decision |

**Recommendation:** option 1 now (dismissing is the owner's action, done in the GitHub UI; this session dismissed nothing), together with option 2 as a low-cost upstream request. Re-check on every rlx release with `cargo info rlx`. Do not do option 3 unless a reachable path appears, for example if NeuroFeed starts loading `.npz`, `.dduf` or rlx packages from user files.

## Open follow-up
- Carried over: rename the "Advanced" section inside the Engine dialog? Should Advanced add a protocol switch on the setup screen? Also a tension measure, the threshold for AI drowsiness, remembered stack vs a later custom-protocol edit, and `rfd`.
- Push: local `main` is one docs commit ahead of `origin/main`. Pushing is the owner's call.
