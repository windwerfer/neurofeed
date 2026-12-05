# HANDOFF: "Advanced" toggle on the session setup

**Branch:** `feedback-compact` (local, not pushed).
**Commits:** `908afd81` core setting, `69a49e4c` UI, then the docs commit with this file (`git log -1`). Earlier on this branch: stage 1c (`b3162b47`, `14ce28c6`, `e52ea218`, `3d82231d`).

## Goal
An "Advanced" toggle on the protocol's session setup screen (owner brief, 2026-12-05). Off by default and persisted. Off: the protocol tile decides the engine, cards show only Sound and Sound settings chips, the engine is a read-only line, and "Show all details" is hidden and has no effect. On: everything as in stage 1c (Engine chip and dialog, "Show all details"). MCP and CLI read and set everything either way, including the toggle.

## Done
- **Core** (`nf-core/src/settings.rs`): `UserSettings.advanced_setup` (persisted in the settings doc, `serde(default)` so old docs load as off), `SettingsPatch.advanced_setup`, `UserSettings::all_details_shown()` (= Advanced and Show all details). The settings tests moved to `settings/tests.rs`, because the file went past 400 lines.
- **UI:** an "Advanced" checkbox at the top right of the setup screen (the row under the top bar, right of the speaker button) and in Settings > Training. `Part::chips` hides the Engine chip outside Advanced. `layer_text::engine_line` builds the read-only line ("Engine: Alpha up, all good channels"). The layer dialog closes an Engine dialog when Advanced goes off, and "Show all details" is shown and applied only inside Advanced. en/de strings.
- **Tests:** a core unit test (default, effect, persistence, old docs); MCP tests (both settings persist; `engine_*`, `layers.add` and `protocol.set` work with Advanced off and Show all details on); the CLI batch sets and reads `advanced_setup`; UI tests (default mode with the line, no chip and no Show all; the toggle at the top right; one click = one command; Show all ignored outside Advanced; the dialog closes; the engine line in en/de). The existing stage 1c UI tests now turn Advanced on first.
- **Docs:** `decisions.md` 2026-12-05, `devlog.md`, `automation.md` (Session layers), `ui-structure.md`.

## Decisions
See `docs/decisions.md`, 2026-12-05.
- The toggle is UI only. Commands never refuse `engine_*` or `protocol.set` because of it.
- `show_all_details` keeps its stored value when Advanced goes off; it is just not applied.
- The engine line is: measure, up/down (trigger above/below), and the channel names or "all good channels". The brief's example "both channels" has no data behind it, so the line names the channels instead.
- The setup screen had no protocol or engine switch other than the Engine chip, so nothing else needed hiding. A protocol is still changed by going back to the tiles, in both modes.

## Open questions
- There are now two "Advanced" labels: the setup toggle, and the collapsible section inside the Engine dialog (smoothing, baseline). Rename the dialog section (e.g. "More")?
- The brief says "protocol switching allowed" when Advanced is on. The setup screen never had a protocol switch (Back leads to the tiles). Should Advanced add one?
- Carried over from stage 1c: a tension measure, the threshold for AI drowsiness, whether a later edit of a custom protocol should change its remembered stack, `rfd`.

## Verify
Run on 2026-12-05 on the code at `69a49e4c`; all passed (408 workspace tests, 126 app tests, layers 18 crates ok, wasm ok).
```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --exclude neurofeed-egui -- -D warnings
CARGO_TARGET_DIR=target/egui cargo clippy -p neurofeed-egui --no-default-features --all-targets -- -D warnings -A dead_code
cargo test --workspace --exclude neurofeed-egui
CARGO_TARGET_DIR=target/egui RUSTFLAGS="-A dead_code" cargo test -p neurofeed-egui --no-default-features
cargo xtask layers
cargo xtask wasm
```

Not checked:
- **Screenshots** (AGENTS.md rule 6): there is no display here. The tests check text, positions and clicks, not the look.
- The app with default features (native audio) and `cargo deny check`. No dependencies were added.
- `views/settings.rs` (app) was already 532 lines and grew by 4; it was not split.

## Next step
1. Take screenshots of the setup screen in both modes, at phone and desktop width.
2. Answer the open questions above.
3. Stage 2: wire `EngineSettings` and `ChimeSettings` into the engine and mixer.
