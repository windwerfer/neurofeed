# HANDOFF: Compact feedback setup (stage 1c: cards, part dialogs, engine settings)

**Branch:** `feedback-compact` (local, not pushed).
**Commits:** `b3162b47` split of `layers.rs` (no behaviour change), `14ce28c6` core, `e52ea218` UI, then the docs commit with this file (`git log -1`).

## Goal
A compact, beginner-friendly session setup that hides nothing for good: a sentence and chips per layer, one dialog per part, a new Engine dialog, and "Show all details". Every field works over the command layer, MCP and CLI. UI and stored state only.

## Done
- **Core** (`nf-core/src/layers/`): `EngineSettings` and `ChimeSettings` per layer, new `chime_*` / `engine_*` fields in `layers.set` / `layers.add`, `sentence` and `chips` in `layers.list`, edited stacks remembered per protocol, `settings.set {show_all_details}`.
- **UI** (`views/`): `layer_card`, `layer_dialog` (centered; bottom sheet below 560 px), `layer_parts`, `layer_engine`, `layer_text`; `layer_music` split into folder and filter. "Show all details" is on the setup screen and in Settings > Training; it shows the same parts in place of the chips. The Volume dialog code is unchanged. en/de strings.
- **Fix:** a cutoff outside 200–8000 Hz from `audio.set` made every `layers.set` on that layer fail.
- **Tests:** core units; MCP (every new field, refusals, reopen, batch rollback, reset); CLI (batch, schema); UI tests that click through the real view and session at 360 to 1000 px; English UI texts = core texts.
- **Docs:** `decisions.md`, `devlog.md`, `automation.md` (Session layers), `ui-structure.md`.

## Decisions
`docs/decisions.md` 2026-11-30. Please check these two:
- **Stacks are now remembered per protocol.** This supersedes "the stack is not persisted" (2026-11-21), because the brief asks for persisted per-layer values. The first layers' sounds and the guard switch stay shared between protocols. `layers.reset` goes back to the template.
- **`engine_*` and `chime_*` are stored only.** The dialogs say so. After an edit, the card sentence describes the saved setup, not what the session plays. Unedited layers match the protocol's scoring.

## Open questions
- There is no "tension" score. Guardrails offer delta, beta and AI drowsiness. Add a tension measure in stage 2?
- The manual threshold is a percentile of the baseline for every measure, but the AI guard uses a fixed probability today. Which one should AI drowsiness use when it is wired?
- A later edit of a custom protocol does not change its remembered stack (only `layers.reset` does). Keep that?
- Still open from 1b: add `rfd` for a real folder dialog?

## Verify
Run on 2026-11-30 on the code at `e52ea218`; all passed (406 workspace tests, 123 app tests).
```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --exclude neurofeed-egui -- -D warnings
cargo clippy -p neurofeed-egui --no-default-features --all-targets -- -D warnings -A dead_code
cargo test --workspace --exclude neurofeed-egui
RUSTFLAGS="-A dead_code" cargo test -p neurofeed-egui --no-default-features
cargo xtask layers
cargo xtask wasm
```
Tip: give the app commands `CARGO_TARGET_DIR=target/egui`; otherwise each `RUSTFLAGS` change rebuilds everything.

Not checked:
- **Screenshots** (AGENTS.md rule 6): no display here. The tests check text, positions and clicks, not the look.
- The app with default features (native audio) and `cargo deny check`; neither is in the list above. No dependencies were added.
- `docs/ui-map.md` still does not exist, so no name map was updated.

## Next step
1. Take screenshots of the setup screen on a machine with a display: phone and desktop width, each dialog, both modes.
2. Stage 2: wire `EngineSettings` and `ChimeSettings` (plus extra layers, layer volume, shuffle, background music) into the engine and mixer, then remove the "stored only" notes in the strings, schema and docs.
