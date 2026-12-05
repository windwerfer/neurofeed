# Decisions (dated, append-only)

- 2026-10-31: The Device dialog keeps Muse BLE discovery and Crown OSC discovery running until the dialog closes. `device.scan {seconds}` stays a timed scan for agents. On Linux, BlueZ omits `Device1.RSSI` once discovery stops, so the watch reads advertisements while the scan is still on and drops a headset that has not advertised for 4 s.
- 2026-10-31: Flutter app removed (lib/, rust/, android/, linux/, windows/, test/, pubspec, rust_builder, Flutter release workflows, tools/golden-dart harness). Reference: tag `pre-rust-port`. Golden fixtures stay in `crates/nf-feedback/tests/golden`; regenerating them needs the Dart harness from that tag.
- 2026-10-29: Flutter dropped; Rust-only, egui on desktop/web/Android. Dart stays as reference until the feedback engine is ported, then is deleted in one commit.
- 2026-10-29: Android = thin native wrapper (permissions, BLE scan/transport via JNI if needed) hosting the same Rust core; it supplies a `DeviceProvider`, and talks to the core through the same command JSON surface.
- 2026-10-29: MCP surface = generic command_list/describe/run/batch + a few typed session tools. Add a command, not a tool.
- 2026-10-29: Command ids are dotted (`area.verb`); MCP tool names use underscores.
- 2026-10-29: Rust workspace moved to repo root; Flutter docs renamed AGENTS.flutter.md / README.flutter.md.
- 2026-10-29: No Dart NFED6 import compatibility work (Flutter is dropped). nf-format keeps the legacy byte layout, but the computed JSONL/thumbnail sections stay empty and band records hold our log10 values; Rust is the only reader.
- 2026-10-29: Wall clock is injected by shells: `recording.start {wall_clock_unix_ms}` is filled by the egui app (web-time) and by neurofeed-mcp in wall-clock mode; manual-clock MCP injects nothing (deterministic). Core never reads a clock.
- 2026-10-29: File output is a shell concern: MCP tool `recording_export {format, start?, path?}` writes natively when `path` is given; core `recording.export` only returns base64.
- 2026-10-29: Mains detection votes per channel window into one shared counter (as legacy); the notch is rebuilt warm (replaying 2 s of raw) on change; recordings freeze the notch in effect at start. Views may call pure `nf_core::dsp` functions on core buffers; all state stays in the Session.
- 2026-10-29: Simulator ids `sim:muse_s`, `sim:athena`, `sim:crown`; `sim:muse` opens `sim:muse_s` (reported id is the canonical one). Athena exposes the legacy 3-channel PPG view (ambient/infrared/red, 64 Hz); its AUX and fNIRS optics are not modelled. HR/SpO2 use the legacy algorithms unchanged (SpO2 = 110 - 25 R, uncalibrated).
- 2026-10-29 (supersedes the Athena part above): PPG/HR/SpO2 only on Muse 2 (`sim:muse2`) and Muse S (`sim:muse_s`). `sim:athena` has no PPG; hr/spo2/ppg queries are disabled there with a reason. Athena optics come in a separate patch set.

## 2026-10-29: nf-feedback, a faithful port of the engine math plus four deliberate fixes

The hybrid plan from `docs/review-feedback-engine.md` is approved, with the current defaults:
- 40th-percentile threshold;
- 75 s success window;
- adaptation every 30 s;
- ceiling at mean + 1.5 SD;
- guard at P75 with a 20 s chime cooldown;
- 45 valid / 60 max calibration seconds.

`nf-feedback` (L1, no clock, WASM-safe) reproduces the legacy Dart engine. Golden fixtures pin it (`crates/nf-feedback/tests/golden`; generator `tools/golden-dart` at tag `pre-rust-port`). It differs from the legacy engine only in these four ways; each has its own `div_*` fixture and test:

1. **Sample time, not wall clock.**
   - The success window, recalibration window, guard cooldown and calibration max-time all use `Input::t`, which is active session time with pauses excluded.
   - In the legacy engine, a pause or jank aged or dropped epochs.
2. **No 1.0 fallback.**
   - Without a baseline threshold, nothing is rewarded and `held_back = [no_threshold]`.
   - The legacy engine rewarded `value > 1.0`, which is wrong for TAR, BTR and single bands.
3. **Same pads for every lane.**
   - The reward feature, inhibit limits, guard delta and calibration all come from the pads with quality ≥ 80 in the same `Input`.
   - In the legacy engine, the feature came from the Rust-side autodrop and the limits from Dart's own pad set.
4. **Muffle in both modes.**
   - A guard warning with `muffle = true` withholds reward (`held_back = [guard]`) in both uptrain and stability. With `muffle = false` it never blocks.
   - The legacy engine blocked only in stability mode, ignoring the flag; in uptrain it only muted the audio while still counting the reward.

**Small behaviour change.** Legacy `clamp(initial, max)` throws when initial > max; we let max win.

## 2026-10-29: feedback session state machine (nf-core::feedback)

- Phases idle → fit_check → calibrating → playing ⇄ paused{user|bad_signal|disconnected} → ended. Driven once per session second by `Session` (injected clock; `clock.advance` in tests).
- Reward uses the legacy target pads (AF7/AF8, Crown PO3/PO4, else all); the fit check passes after 3 s of all target pads ≥ 80.
- Calibration: 45 good seconds or 60 s of sample time, whichever first (bad signal extends it to 60 s). Sample time stops while no data arrives, so a dropout does not use up the window. Fewer than 10 good seconds goes back to the fit check. "Start now" (`calibration.skip`) needs ≥ 10. The last baseline is stored per device+protocol for `calibration.reuse`.
- Timing: no usable target pad for 10 s → auto-pause; it auto-resumes after 2 good s. No data for 1.5 s counts as disconnected: paused. (The 10 s grace end is superseded by 2026-11-19: a link loss never ends a session.)
- Protocol and length are locked while a session runs. `threshold.set` (percentile) is the one live control; it is disabled for stability and during calibration.
- One `SecondResult` per second (`feedback.result.get`, UI). The reward chime fires on the rising edge into target (`Event::Chime`).
- The AI sleep guard (`ai.a_vig`) is not ported: Sleep Guard is listed as unavailable, and the other protocols run without a guard.
- `sim.fault` (bad pads / dropout) is a test hook; it does not reconnect.

## 2026-10-30 Artifact detection (movement, blink, jaw)

- Ported legacy `compute_movement` (std of |accel| over 2 s, gate 0.05 g) and `GestureDetector` blink/clench (5x / 100 µV bin energy, 3x gamma) into `nf-dsp::artifact`; eye up/down not ported (experimental, not used for gating).
- Deviation: the blink baseline learns only from quiet bins (legacy learned from every bin, so blinks every ~2 s stopped being counted). Clench already did this.
- Legacy `_sampleIsClean` uses a 1 s buffer after the last event, which at 1 Hz ticks means only the current second is dirty; we do the same. Priority movement > blink > jaw.
- Recordings now carry accelerometer (tag 3) and 1 Hz movement score (tag 8). `sim.fault` gains `motion`, `blink` (one ~110 ms 300 µV bump every 2 s), `clench` (20 µV 37 Hz). New query `artifact.status`.

## 2026-10-30 Band Stability defaults

Window 10 s, difficulty 0.10 (legacy Dart `StabilityConfig`; bounds window 1..30, difficulty 0..0.5). Replaces the earlier guess of 0.2.

## 2026-10-30 Desktop chime (cpal)

`native-audio` feature (default) plays the same 660 Hz / 0.85 s envelope as Web Audio through cpal 0.16; one stream opened lazily on the first chime, triggered via an atomic counter (no locks in the callback). No device: logs once and stays silent. Linux builds need `libasound2-dev` + `pkg-config` (or `--no-default-features`).

## 2026-10-30 History (nf-store)

- `nf-store` (L1, UI-free): `Store` trait; `MemoryStore` (wasm, tests) and `SqliteStore` (feature `sqlite`, rusqlite bundled, native only). One `sessions` table, body as BLOB (`PRAGMA user_version = 1`).
- Every `feedback.start` auto-starts a recording unless one is running; it stops when the session ends. Every finished recording is saved (protocol + summary when it has feedback seconds).
- Commands: `history.list`, `history.get` (meta + per-second feedback), `history.export` (nfed6/raw_body/edf), `history.delete {id, confirm}` (needs confirm=true; disabled with "no saved sessions").
- Desktop: `NF_DB` or the user data dir (`~/.local/share/neurofeed/history.sqlite`, macOS Application Support, Windows %APPDATA%). `neurofeed-mcp`: memory unless `--db`/`NF_DB`. Web: memory only for now.

## Leftovers after History (2026-10-30)
- **Web history = IndexedDB** (`nf-store` feature `indexeddb`, wasm only): the sync `Store` is a cache over IDB; rows load async on start and `Store::take_changed` makes the session re-list on the next tick. Sessions saved before the load finished are renumbered above the persisted ids. Verified in headless Chrome: 3 demo sessions survive a reload (`/workspace/web-history-idb.png`).
- **Local time**: the core stores UTC Unix ms; only the shell formats in the viewer's zone (chrono `Local`, `wasmbind` on web).
- **Band Stability settings**: `stability.set {window?, difficulty?, reset?}` (locked while a session runs), value in `feedback.status.stability`; applies only to stability protocols. Settings view has sliders (one command per drag release).
- **Start params on web**: `?view=…&demo=…` mirror `NF_VIEW`/`NF_DEMO`.
- **CI**: `.github/workflows/rust-ci.yml` (moved from `ci/` on 2026-10-31) on pushes to egui-prototype and main, PRs, weekly. Runs every gate; installs `libasound2-dev libdbus-1-dev`.

## Phase 6: real devices + agent bridge (2026-10-30)

- **`nf-device`** (native only; features `ble`, `osc`): `MuseProvider` (muse-rs fork + btleplug, lazy tokio runtime, 18 s connect timeout, ids `muse:<ble id>`), `CrownProvider` (std UDP hub on 9000, layout detection, ids `crown:<device id>`, 5 s seen TTL), `PushProvider` (any platform wrapper — e.g. the future Android app — pushes blocks/announces devices via a handle). `nf-core` does not depend on it (layers test).
- **Provider trait** gains `can_scan/scan/scanning/last_error`; `DeviceSource::link()` → `connecting|streaming|lost{reason}` in `device.status.link` + `Event::LinkChanged`. No auto-reconnect yet (Lost stays until the user reconnects).
- **`device.scan {seconds 1..=60, default 8}`**: disabled with reason when only simulators are registered (web, `--no-hardware`). Provider errors (no BLE adapter, port busy) are in `device.status.provider_errors` and shown in Settings.
- **Bridge**: 127.0.0.1 TCP + 256-bit token in a 0600 discovery file (portable incl. Windows; Unix sockets would not be). Newline JSON; requests run on the UI thread via `nf_mcp::run_tool` (same dispatcher as the stdio server, `ClockMode::Host`). Opt-in (`NF_BRIDGE=1` / Settings toggle) because it grants full control. `nf-mcp` feature `server` (rmcp/tokio) is off in the app.
- **`ui_inspect`** re-runs the UI once off-screen with AccessKit on and returns the tree (role, label, value, disabled, toggled, rect). Side effect: eframe `accesskit` is on, so the desktop app is now screen-reader visible.
- **`screenshot`** uses `ViewportCommand::Screenshot` (real window pixels, PNG); 5 s timeout if the window is minimized.

## 2026-10-30 Feedback audio + drowsiness guard

- **`nf-audio` (L1, wasm-clean)**: `Cue` = what should sound (computed in `nf_core::audio::cue` from phase + last record: background in calibrating/playing, reward in playing, pct, muffle, warning). `Mixer` renders it (no device I/O); hosts pull frames: cpal on desktop, a ScriptProcessorNode on web (AudioWorklet would need a separate JS/wasm worker; later if glitches show).
- **Outputs ported 1:1 from Dart**: rain 5 stages (volumes 1/.7/.45/.2/.04, cutoffs 9000…900 Hz, bounds 20/40/60/80, hysteresis 3, start stage 3, 0.5 s slew, muffle 900 Hz/0.04); binaural swell (L carrier, R carrier+beat, gain × pct/100, ×0.05 muffled, 5 presets); music low-pass min..max by pct (invertible, 1.2 s slew, muffle = min). Guard one-shots rate-limited by the engine (20 s); alarm loops and ramps 0.12→1 over 60 s; cough rotates 3 clips.
- **Assets**: Opus has no pure-Rust decoder, so clips are re-encoded to Ogg Vorbis (`assets/audio/ogg`, same licenses) and decoded with symphonia (also MP3/FLAC/WAV for the music folder). Clips decode lazily (desktop: worker thread; web: on first need). Calibration voice clips are not ported.
- **Guard**: legacy default scorer is the AI model `ai.a_vig` (not ported). Protocols with a guard lane get an **opt-in** band-math guard (`guard.set`, `band.delta` > p75 of calibration, legacy muffleReward per protocol). Off by default because it is not the legacy scorer. **Sleep Guard stays unavailable**: its legacy spec says "no band.delta fallback".
- **Fix**: `feedback.start` reset the Band Stability setting to defaults; the trainer now keeps stability + guard across starts.
- Audio settings are not persisted yet (in-memory like the other settings); `music_dir` lives in `AppState` so MCP can set it, only the desktop shell reads the folder.

## Import (EDF/EDF+, Mind Monitor CSV, .neurofeed / raw)

- New L1 crate `nf-import` (wasm-clean): format sniffing, montage matching (Muse 4 + AUX or Crown 8; anything else is refused with the labels found), resampling (`nf_dsp::resample`, windowed sinc) to the device rate, provenance (dropped channels, resampled, reference, prefiltering, interval coverage, warnings, annotations).
- **Bands**: files with raw EEG get bands by replaying it through the live `Signal` pipeline (same cadence as a live recording, 0.1 s); files that only carry bands (Mind Monitor interval CSV, band-labelled EDF) keep them (`bands_from_file`).
- **Time**: EDF and Mind Monitor stamp local time; the shell injects `utc_offset_minutes`. NeuroFeed's own EDF export stamps UTC (recording field ends in `neurofeed`) and is read as UTC. Legacy `.neurofeed` (ms timestamps, ISO startedAt) is rebased to session seconds.
- Annotations (EDF+ TALs, Mind Monitor Elements, EDF+D gaps → disconnect) and provenance live in `SessionMeta.import` (sqlite schema v2, v1 migrated with `ALTER TABLE`).
- Commands: `history.import_preview` (query, nothing saved) and `history.import` (saves). The UI dialog shows kept / not imported / warnings before saving; desktop: path field or drop, web: file picker or drop. Max 96 MB.

## Streaming out (OSC)

- Core (`nf_core::streaming`, wasm-clean) chooses the groups, aligns channels (legacy `GroupMixer`, 128-sample queues) and encodes OSC 1.0 (big-endian float32). The shell registers a `nf_types::DatagramSink` (desktop: `nf_device::UdpSink`); the web build has none, so `streaming.set {enabled:true}` is refused with that reason.
- Legacy wire format kept: `<prefix>/<group>`, `[t_first, row-major values]`, chunks EEG 12 / PPG 6 / IMU 3 / Bands 1, EEG = conditioned signal, defaults `192.168.1.100:9000`, `/muse`.
- Differences: time is session seconds (not device epoch); IMU is accelerometer only (3 ch, no gyro in our sources); bands are 10 Hz snapshots (log10 µV²). Streaming follows Pause (the signal pipeline is paused too). Settings are in-memory like audio.
- LSL / BrainFlow: not ported yet (LSL needs the C liblsl; decision pending).

## Trust model (per-second trust records)

Each feedback second now writes a `Record::Trust` (tag 12) right after its
`Feedback` record, with the same timestamp: native value, percent, threshold
percent and a bit field (dirty reason in the low 3 bits — movement, blink, jaw,
pads, no_signal — then held-back reasons, guard warn/chime/muted, produced).
We chose a new binary record over JSON in the meta so live and saved sessions
go through one encoder (`feedback.trust` and `history.trust` build rows the same
way). Older sessions have no trust records; their non-clean seconds report
`dirty: "unknown"`. Trade-off: readers older than this tag reject the new
record, so files written now do not open in builds from before this change.
Seconds with no feature at all (no verdict, not an artifact) are `no_signal`.

## Protocol Builder (custom protocols)

`Protocol` is now owned data (`String` fields, `builtin()` instead of a
`'static` table) so custom protocols and built-ins share one type. Custom
protocols are stored as `ProtocolDraft`s (schemars-checked, the same shape the
`protocol.save` command takes) in a named store document `custom_protocols`:
a `docs` table in SQLite (schema v3) and `localStorage` in the browser (read
synchronously at startup; IndexedDB stays for sessions). Drafts that no longer
validate on load are skipped with a store error event rather than failing the
start-up.

The builder offers only what the engine runs today: percentile uptrain on one
of the six band features, eyes, length, beta/delta ceilings and the band-math
guard lane (offered, still off by default). The stability policy, sounds,
calibration variants and colours of the legacy builder are not editable; a
copy of Band Stability or Sleep Guard says so in `notes`. Ids are slugs and
cannot shadow a built-in; saving an existing id needs `replace`. A batch that
fails after `protocol.save` rolls the document back as well.

## Trust pane and feedback dashboard
One `views::trust::pane` renders live training, the end-of-session summary and History detail: percentile/value plot with calibration shading, per-second state strip (in zone / below / held / dirty / idle), hover explanations, totals and dirty breakdown. The live pane is cached on result count and last timestamp. The training header shows progress and a Trust toggle; the indicator adds a percentile meter with the threshold tick.

## Session metadata and persisted settings
`SessionMeta` gains `notes` (user text, ≤ 4000 chars, edited via `history.notes`) and `context` (snapshot at save: protocol, minutes, percentile, guard, mains, audio, user settings, app version). SQLite schema v4 adds the two columns (migrated from v1–v3). A rolled-back batch restores edited notes in the store.
All user settings live in one store doc `settings` (`nf_core::settings::Persisted`: user settings, audio, mains, band scale, music folder, Band Stability, guard flag). It is rewritten after any successful state-changing command when its JSON changed, loaded in `with_store`, and re-written after a rollback. New `settings.set` / `settings.get`. Debug mode (default on) controls whether simulators are listed.

## Settings sections, About and onboarding
Settings is a section rail (General, Devices, Training, AI, Recording, About) with cards from one `CARDS` table; the search box matches section + title + terms across all sections. The AI card is a placeholder until the REVE / CBraMod decision. About embeds THIRD_PARTY_NOTICES.md. The first-run tour (five pages, Skip / Back / Next / Start) shows while `settings.onboarded` is false; runs started with NF_DEMO / NF_VIEW skip it without persisting anything.

## Nerd sheet and PDF export
- Nerd sheet (`feedback.nerd`): reward pile histogram (24 bins, threshold/live markers kept inside), live value, threshold percentile, mean, spread, n, success rate; guard pile when a guard runs. Anchored bottom-right so the header toggles and trust pane stay usable.
- PDF report: own minimal PDF 1.4 writer in nf-format (`pdf.rs`, Helvetica/WinAnsi, text/rect/polyline, ~150 lines) instead of a crate — wasm-clean, no font embedding. Non-Latin-1 characters become `?` (accepted for now; embedding a TTF would be the upgrade). `history.export` format `pdf`; `recording.export` rejects it (needs the stored session). One page: title, info, totals, percentile/threshold plot + trust strip, notes, recording context.

## LSL: own pure-Rust crate `pure-lsl`, sending only (2026-10-30)
- Existing pure-Rust crates exist (rlsl 0.0.6, labstream 0.1.2, lsl-core 0.0.1; `lsl`/`lsl-sys` are liblsl bindings). We still wrote our own, designed from the protocol (liblsl studied, not translated); publishing is the owner's call (`publish = false` for now).
- Outlet only: ~1.3k lines. An inlet (resolver, XML parse, TCP client, time correction) estimated +65% > 30% budget → not built.
- Protocol 1.10 only (1.00 → 505), little-endian, timestamps = local monotonic clock at send. Slow consumers drop chunks (bounded queue), counted.
- NeuroFeed: `StreamOutlets` trait in nf-types, `LslOutlets` in nf-device (feature `lsl`, native only); web build has no transport and `streaming.set {protocol:"lsl"}` errors there.
- Interop: tests/interop.rs (pylsl, gated on PURE_LSL_PYTHON), scripts/lsl_e2e.py for the whole app.

## AI models (nf-ai) — 2026-10-30

- Reused the existing Rust REVE (reve-rs, rlx pinned `=0.2.14`, vendored rlx-cpu patch) and CBraMod (Candle) inference as the `nf-ai` crate; no flutter_rust_bridge layer. Heads ship embedded (f32bin).
- Runtime boundary: `nf_types::AiRuntime` trait; `nf_ai::NativeAi` (one worker thread, one model loaded at a time, skip-if-busy, one window/s). Registered only on native builds.
- Web: models are desktop-only. `nf-ai` core compiles to wasm without features, but Candle pulls getrandom (no wasm_js), weights are 20–280 MB, and REVE takes ~530 ms/window natively single-threaded. The web build reports "AI models run in the desktop app only" and gates every `ai.*` command plus Sleep Guard via `has_ai`.
- Sleep Guard is AI-only (`guard_only`): staged calibration (artifacts → eyes open → eyes closed), no reward lane, no band-math fallback; start is blocked with the model's not-ready reason.
- AI guard is the default for guard-lane protocols when the selected model is Ready; band math stays opt-in (`guard.set`, off by default).
- Threshold: fixed 0.50 by default (0.05–0.95), or p75 of the eyes-closed calibration AI samples; switchable mid-session.
- REVE scores 2 s windows (512 samples @ 256 Hz) as its head packs' manifests say; the legacy app fed 4 s (changed 2026-10-31, owner OK).
- AI baseline samples wait for V_clear, as in legacy: V_clear comes from the staged eyes-open step, or from the whole baseline of an eyes-open protocol. Eyes-closed unstaged protocols (Rest Awake) therefore collect no AI baseline; percentile mode has no threshold there and the fixed threshold applies.
- Batches: `ai.set` rolls back with the rest of the state; `ai.load`/`ai.unload` are undone by reloading or unloading the model that was loaded before the batch. `ai.install`/`ai.remove` are refused inside a batch before any step runs: they write or delete model files (a download keeps going on its own thread), so they cannot be rolled back.
- REVE is gated on Hugging Face: import only; CBraMod downloads (sha256-verified, .part + rename).
- Verified: CBraMod vs Python reference max_abs 1.6e-7; REVE runs on the real weights (dim 512).

## UI pass vs legacy Flutter (2026-10-31)

- Sleep Guard calibration shows a red "No awake reference" banner when the
  eyes-open step produced no AI score; those seconds do not count.
- Recordings auto-save; the top bar offers "Discard last recording" instead of
  the legacy Save/Discard modal.
- Bands defaults to the legacy "Over time" chart (60 s, chosen electrodes,
  toggleable bands); egui's bar view stays as an option.
- Settings > Training > Calibration "Always staged" ported (off by default).
- F11 toggles fullscreen (legacy cinema mode). UI strings use ">" (font lacks the arrow).
- Not ported yet: crash recovery of interrupted sessions; history multi-select,
  bulk export and thumbnails; opening a recording in the graph views; Movement
  (IMU) and optical overview panes; Muse AUX channels / AUX recording;
  Follow/Inspect scrolling; moving the save folder; debug feature override;
  "Reduce audio stutter"; Crown quality source; eye up/down markers.
  Android-only items (multicast lock, foreground capture) are N/A.

## 2026-10-31 — last pre-Android port items

- **Muse AUX** is a side stream (`nf_core::side`), never part of `Signal`,
  bands or feedback, so pad / freshness logic is unchanged. Devices always
  forward AUX (Classic AUX1, Athena electrodes 4–7 → AUX1–4); the session
  filters by Settings (`muse_aux` off by default; `record_aux` only applies
  while `muse_aux` is on), matching legacy semantics. Recorded AUX is
  exported to EDF as extra signals.
- **Crown signal quality source** (default Crown, legacy): the 8-float
  `signalQuality` OSC leaf is mapped with the legacy curve (0.75 → the
  usable threshold, linear to 100). A frame stays valid 1.5 s; without a
  fresh one the computed score is used. The single overall value is ignored.
- **Eye up / down markers** (legacy gesture.rs frontal − temporal level with
  an EWMA baseline) plus double blink / double clench (two within 2 s) are
  saved in the session context and shown on the trust plot; off by default.
- **Feature override** is debug-only (`feedback.override`, cleared when
  debug mode is turned off). It replaces the feature in calibration and
  training; pad gating still applies, so it cannot reward a bad-signal second.
- **Replay** (`history.open`, `replay:<id>`) drives a saved session through
  the normal device path in real time; replays are never recorded again
  (so a training on a replay is not saved).
- **Crash recovery** checkpoints the flushed body to a `blob_chunks` table
  every 10 s. IndexedDB (web) has no blob support yet, so the web build has
  no crash recovery; noted for later.
- **Move save folder**: `VACUUM INTO` the new folder, verify the row count,
  switch, write a `history.location` pointer in the default data dir, then
  delete the old file. Refused while recording and when `NF_DB` is set.
- **Follow / Inspect** applies to Raw EEG (2/4/8/10 s), Bands over time
  (15/30/60/120 s; history grown to 120 s), Spectrogram (10/20/30 s) and
  Movement (5–30 s). Dragging enters Inspect, anchored to session time.
- **"Reduce audio stutter" is not ported.** Legacy toggled SoLoud's AAudio
  "stable" profile on Android only. Desktop cpal / web audio have no
  equivalent problem today; revisit with the Android audio backend, where
  cpal's AAudio buffer size is the matching knob.
- Arrow glyphs (→ ▶ ⏸ …) come from a 12 KB DejaVu Sans subset as a font
  fallback (DejaVu licence in THIRD_PARTY_NOTICES.md).

## 2026-10-31 — simulator faults
- `sim.fault.add {kind, duration_s?, channels?, reconnect_after_s?, clean_fraction?, value?}` / `sim.fault.clear {id?}` (kinds: disconnect, movement, blink, clench, noise, spikes, glitch, out_of_range). They show in `app.status.faults`. Options are flat and typed (`kind` is an enum), and an option for the wrong kind is refused.
- Every device's NaN / inf / |x| > 2000 µV samples are zeroed before the recorder and filters see them (protects the IIR state). The pad scores 0 for 2 s, and its samples are flagged `FLAG_BAD`. Missing sample time is filled with flagged zeros (`FLAG_GAP`). Raw EEG shades gaps grey and bad data red, and draws clipped points red. Bands break the line on gaps.
- Batch limits: see docs/batch-limits.md. history.delete / history.import / recovery.* are now refused in batches, like ai.install / ai.remove.
- Mid-stream faults: `sim.fault.*` run against the live app through `neurofeed-mcp --bridge` (same dispatcher). Settings → About → Debug mode has a fault panel with one button per kind, a duration, the active list and Clear. While the link is down, the signal pads every channel with gap samples up to now, so plots keep scrolling and quality reads 0. A band window that spans a gap produces no snapshot, so the Bands line breaks instead of diving to −∞. Movement shades gaps and dropouts in grey and breaks the line.

## 2026-11-03 — neurofeed-cli
- `apps/neurofeed-mcp` became `apps/neurofeed-cli` (modeled on photocraft-cli). Subcommands are `list`, `describe`, `run <id|tool> [json]`, `batch <file|->`, `serve` (JSON lines `{id, method, params}` → `{id, ok, result|error}`) and `mcp`. Global flags: `--device`, `--no-hardware`, `--manual-clock`, `--db`, `--bridge [FILE]`. Everything goes through `NfMcp::call`; there is no second dispatcher. The `neurofeed-mcp` binary is still built from the same source and defaults to `mcp`. Exit codes: 0 ok, 1 command failed, 2 invalid input. Docs: `docs/automation.md` (it replaces docs/mcp.md).

## 2026-11-06 — monitor foundation (UI port milestone 1)
- Owner decisions for the Flutter-parity port (plan: `docs/ui-port/monitors.md`): Bands shows **log absolute (dB) or relative %** (persisted `scale.set`). Relative = each band's share of the sum of the **visible** bands, computed from **linear** power averaged over the selected electrodes. Compact navigation is a **hamburger drawer** and the bottom bar is gone. Raw EEG defaults to sweep with one stacked plot per device EEG channel (follow-on). Histogram/PSD become one averaged panel with the same electrode chips (follow-on).
- **Phone landscape is immersive** on monitor screens (graph only; `.ai/contracts/ui-layout.md`).
- The **monitor viewport** (Follow/Inspect, window, zoom, pan) moved from egui temp data into `nf_core::monitor`, with the commands `monitor.viewport`, `monitor.zoom`, `monitor.pan`, `monitor.display` and `monitor.get`. Window lengths and hidden bands persist. Electrode choice and inspect position do not. Disconnect returns every monitor to Follow. Bands history grew to 30 min (18 000 snapshots) for the legacy zoom cap. This supersedes the 2026-10-31 "Follow / Inspect" bullet for Bands; Raw EEG, Spectrogram and Movement still use the old view-local viewport until their milestone.
- Band palette now follows the legacy app (δ #4FC3F7, θ #FF7043, α #66BB6A, β #AB47BC, γ #FFA726).

## 2026-11-07 — auto-reconnect simulators, safe area, smooth Follow, perf overlay
- **Simulators reconnect like devices** (owner): the last device that streamed is the target, `sim:*` included, so a restart reconnects a simulator the user chose last (no BLE scan: simulators are always listed). Switching device replaces the target. **The user's Disconnect is now persisted** (`auto_suspended` in the settings doc) for every device: a restart after Disconnect connects nothing. A missing real target never falls back to a simulator. Supersedes rules 4, 5, 6 and 9 of `.ai/contracts/device-autoconnect.md` as of 2026-11-03.
- **Safe area**: egui 0.37's root `Ui` spans the whole viewport (not `content_rect`), so `ui::show_with` lays the app out in a child limited to `ctx.content_rect()` and paints the covered strips in the panel colour. Android insets: the `systemBars | displayCutout` listener wins over the deprecated poll; the 28 pt top fallback applies only while Android has reported nothing. Points = px / (native ppp × zoom) of the same frame.
- **Smooth Follow** (Bands): the right edge is `nf_core::monitor::FollowClock`, trailing the newest snapshot by `FOLLOW_LEAD_S = 1 s` (Flutter `bandsFollowLeadSeconds`) and advancing with presentation time; points keep their timestamps. While live + Follow the monitor requests vsync repaints; otherwise the 100 ms repaint stays. Leaving Follow (drag, wheel, off-edge zoom, Inspect) freezes at the presented edge.
- **Perf overlay**: `settings.set {"perf_overlay": true}` (Settings → About → Debug mode). Shows FPS, frame interval (time between drawn frames) and eframe CPU time of the previous frame. It requests no repaints.

## 2026-11-07 — Raw EEG milestone
- Raw EEG follows Flutter: stacked full-width panes per device channel, sweep by default (scroll selectable), Y scale Auto / ±50 / ±100 / ±200 µV with one shared Auto scale, `m:ss` axis under the last pane. New command `monitor.raw {mode, scale, electrodes}`; mode and scale persist (`raw_mode`, `raw_scale` in the settings doc). The old card grid, its fixed ±60 µV and the view-local viewport for Raw EEG are gone. In Inspect the sweep becomes a time-ordered hold. Details: `docs/ui-port/monitors.md`.

## 2026-11-07 — signal ring 60 s
- `signal::BUFFER_S` 10 → 60 s (raw + filtered + flags per channel, ≈1.1 MB for 8 ch at 256 Hz). Raw EEG Inspect pans through it; with 10 s the default 8 s window could only move 2 s, which read as a broken drag. `raw.get` / `histogram.get` accept up to 60 s. DSP windows are unchanged.

## 2026-11-07 — signal ring 5 min
- Owner: keep 5 min. `signal::BUFFER_S` = 300 s, preallocated exactly per ring (raw f32 + filtered f32 + flag u8 = 9 B/sample/channel): 691 200 B per channel at 256 Hz, ≈2.8 MB Muse (4 ch), ≈5.5 MB Crown (8 ch), measured by `Signal::heap_bytes` in `tests/monitor.rs`. Before, `vec![VecDeque::with_capacity(cap); n]` gave clones without capacity that grew by doubling past the cap. Ring reads use `VecDeque::range` (no skip scans); Raw EEG copies only the visible window via `Signal::slice`. `raw.get` is capped at `RAW_GET_MAX_S` = 60 s (payload); `histogram.get` reads up to 300 s (transient copy ≤ 300 KB per channel). Muse AUX and accelerometer stay at 30 s (`side::SIDE_S`). DSP windows are unchanged (1 s bands/PSD, 2 s filter re-warm).

## 2026-11-07 — Band snapshots at 4 Hz (local estimator)
- Locally computed bands (Muse, Crown raw, simulators, imports) are snapshotted
  every `signal::BAND_INTERVAL_S` = 0.25 s (was 0.1 s) on a source-time grid.
  The 1 s analysis window, filters, PSD math and smoothing time constants are
  unchanged; bursts produce one snapshot of the newest window, not a backlog.
- One internal parameter: `Signal::with_band_interval(s)` (clamped 0.25..=1 s)
  supports 1 Hz through the same scheduler; no user setting, no second path.
- Native cadence (not configurable): the app currently has no native Crown
  band-event ingestion — Crown bands are computed locally from raw EEG. When
  native Crown band events are ingested they must keep device timestamps and
  cadence (not resampled). HR/SpO2 estimates keep their own ~1 Hz cadence;
  render FPS is independent (FollowClock).
- 1 h band history: 14,400 snapshots cap + 3600 s age eviction.

## 2026-11-07 — Raw Sweep freezes on its slot
Sweep → Inspect keeps sample x positions (freeze at slot end, blank right of
the cursor) instead of re-anchoring the newest sample at the right edge.
`monitor::Span` gained `ahead_s` (Raw Sweep: one window; others 0).

## 2026-11-07 — Analysis exclusion, shared channel selector, PSD
- Global analysis exclusion (contract `.ai/contracts/analysis-exclusion.md`),
  core module `nf_core::analysis`; persisted `excluded_channels` (device id →
  names). Artifact (blink/jaw) detectors still read all frontal/temporal pads
  (they can only flag more, never invent signal) — known limitation.
- Shared `monitor::channel_selector`: chips while they fit (~45 % of the
  row), one "Channels n/m" dropdown in compact layout or narrow windows.
- PSD: Welch 1 s Hamming, 50 % hop over the epoch (2/4/8 s, default 4,
  Flutter), linear mean over (channel, gap-free segment) then dB. Flutter
  averaged the *signals* before the FFT; we average spectra (correct for
  power). Bands strip 7:3, epoch shaded, strip time older than the 5 min raw
  ring dimmed ("no spectrum").
- Quality hint thresholds: reuse the existing usable gate 80 (Muse: 1 s
  conditioned std 1–15 µV, little mains; Crown: signalQuality ≥ 0.75) and the
  score's own 50 tier; heuristic contact scores, not validated clinical
  measures — the hint says "contact", never "clean EEG".
- Top bar: notch selector removed (Settings → Devices only; MCP `mains.set`
  unchanged). Record is a red dot; Pause sits left of it and shows only while
  recording or paused. Pause semantics unchanged: `stream.pause` freezes the
  views' incoming band data — it does **not** pause the recording or
  acquisition (mismatch with "pause recording" wording noted). The `t = …`
  label left the normal UI: `AppState::time` is the session clock since app
  start (frame dt capped at 1 s, so not wall uptime; manual in MCP tests);
  now in the debug overlay as "session clock".

## 2026-11-07 – Overview timeline, Histogram, Spectrogram (owner approved)
- **Overview** (`ui/overview.rs`): one shared minimap widget (Bands history ≤ 1 h) replaces the PSD-only strip; used by Bands, Raw EEG, Histogram, PSD, Spectrogram. Each view has its own overview viewport (`*_overview`, PSD keeps `psd_strip`) and the overview only moves its own host: no cross-view linking. Shade drag = pan host (freezes at the presented edge, so Raw sweep → Inspect does not jump), edge drag = resize host window, tap = jump, outside drag/pinch/Ctrl+wheel = the overview's own pan/zoom, vertical drags ignored (phone scroll intent). Time older than the host's detailed data (raw ring / spectral history, 5 min) is shaded and labelled. Toggle per view, saved (`monitor.overview`); default on only for PSD and Spectrogram. Graph-only phone landscape has no toggle chrome, an enabled overview stays (25 % of the height, min 56 pt; dropped below 200 pt total).
- **Histogram**: one pane, **pooled** samples of the selected eligible pads (each pad mean-removed), % of samples per bin, 64 bins over ±50/100/200 µV, epoch 2/4/8 s with Follow/Inspect over the 5 min raw ring, hairline readout. Deviation from Flutter (`meanEegWindow` averaged waveforms sample by sample): averaging cancels anti-phase pads and shrinks σ silently (test `pooled_histogram_does_not_cancel_opposite_phases`).
- **Spectrogram**: `Signal` keeps 300 s (1 200 columns × 0.25 s) of per-channel **linear** PSD (bins 0..=64 Hz), one shared timestamp per column on the source clock; a window with a dropout produces no column (a visible hole), a channel with bad samples gets an empty entry for that column. The view averages linear power of the eligible selection per column, then dB; exclusion therefore applies to old columns too. Memory (measured, `tests/overview.rs`): Muse 4 ch 1.33 MB, Crown 8 ch 2.66 MB (65 bins at 256 Hz). Rendering: only visible columns are averaged into one texture (≤ 1 201 × 61), rebuilt when a column arrives or selection/window/lock change. Plasma 5-stop LUT (Flutter), 0–60 Hz axis, colour bar, dB Auto (visible min/max from 1 Hz, 5 dB steps, ≥ 20 dB) or locked (`monitor.spectrogram`, saved). `spectrogram.get` without `channel` now returns the averaged display selection with `times`.

## 2026-11-07 – Overview refinements (owner t156u)
- Bookmarks: long-press (≥ 0.55 s, < 8 pt movement) on the shaded window bookmarks the host's shown window (end + length); a row of chips appears under the minimap only when bookmarks exist. Tap a chip = that window in Inspect (this view only); long-press = remove. Not on Android (platform identity, `cfg!(target_os = "android")`): a small bookmark icon at the shade's bottom-left and a × per chip. One press fires at most once and its release never taps/pans. Session-local, max 8 per view, de-duplicated, cleared on connect; expired ones stay as struck-through chips and are not jumped to. Recording annotations are separate (not reused).
- In-graph span menu top-left inside the minimap (same presets as the toolbar, plus 10/30/60 min), drives the overview viewport only; its input never pans the minimap. Shown in graph-only landscape too (in-graph control).
- Window menus show arbitrary lengths alone (`1m06s`), no "(custom)".
- Host Follow re-engages its overview's Follow; overview ≥ host window.
- 2026-11-08: HR+SpO2 view = dual-axis 1 Hz timeline (SpO2 blue left %, HR red right bpm, gaps for missing/unreliable seconds, mean lines) over an optional raw "Pulse waveform (PPG)" detail (5 min native-rate, all optical channels, saved toggle default on). The timeline is the waveform's overview (shared overview widget: shade drag/resize/tap, bookmarks, span menu). Means: retained hour, or the running recording (sum/count, reset per recording). Optics ingest while paused (Pause freezes the view only). Estimator unchanged except: never across a raw gap, no catch-up burst after a gap, reliability gates (HR conf ≥ 0.6, SpO2 perfusion ≥ 0.1). SpO2 stays uncalibrated and labelled so. Disk-backed loading is a later step (owner approval pending).


## 2026-11-19: Never auto-stop a feedback session (owner)

- Supersedes the 10 s disconnect grace end (2026-10-29) and the 2026-10-12
  contract text. Law: `.ai/contracts/feedback-disconnect.md`.
- Why: a session is someone's hour of training. A headset that is turned off
  or out of range for a moment must not throw it away; only the user ends it,
  after a warning.
- User Disconnect during a session asks first; Confirm ends the session
  normally, then disconnects (`device.disconnect {end_session: true}`; without
  it the command is refused).
- A lost link pauses everything (feedback, all sound, training and
  calibration time) and auto-reconnects the same device. After 15 s
  (`RECONNECT_PROMPT_S`) the user is asked: Keep waiting
  (`feedback.keep_waiting`) or End session (`feedback.stop`). No timeout.
- While a session is open only its own device can connect (in place).

## 2026-11-20: Long jobs are commands with stepped work

- `job.start {command, params}` wraps the long commands (`history.import`,
  `history.export`, `recording.export`, `ai.install`, `ai.load`;
  `nf_core::jobs::JOB_COMMANDS`). `job.status {id?}` gives state, progress
  0..1 and, once done, the wrapped command's own reply. `job.cancel {id}`
  stops a job. The sync commands are unchanged, so callers that do not
  need progress keep working.
- Why commands, not MCP progress notifications or a new tool: every shell
  (UI, CLI, JSON lines, bridge, Android) reaches them the same way, they
  work on web, and agents poll them with the manual clock like everything
  else (AGENTS.md §4 "add a command, not a tool").
- Work is a stepped `nf_core::jobs::Work` that owns a snapshot of its
  inputs. Without a runner the session steps it once per `advance`
  (deterministic; wasm-clean, no threads in nf-core). A native shell
  injects a `JobRunner` (`nf_mcp::ThreadRunner`: desktop app, wall-clock
  CLI) to run the same steps on a thread. AI jobs watch `AiRuntime` state.
- A cancelled or failed job changes nothing. The only side effect (storing
  an import) happens on the session thread when the job finishes. An AI
  install writes `.part` and renames it at the end, so a cancel
  (`AiRuntime::cancel_install`) keeps an earlier copy. A cancelled
  `ai.load` puts back the model loaded before. Jobs live outside
  `AppState` and do not step inside `command_batch`, which refuses
  `job.start` and `job.cancel`.
- Limits: 4 running jobs, one AI job, the last 8 finished jobs kept. Export
  encoding (EDF, NFED6) and the PDF report are one step each, so they cancel
  only between steps. Base64 output and import banding are chunked.

## 2026-11-20 Movement on the shared monitor chrome
- Movement uses the core viewport `movement` (presets 15 s, 30 s, 1, 2, 5 min; default 30 s) and the shared toolbar, input, overview and trace code; the view-local viewport is removed. The accelerometer ring grows from 30 s to 5 min (`side::ACCEL_S`, like the raw EEG ring); the window lengths of the monitor follow the retained history.
- New command `monitor.movement {traces?, range_g?}`: `traces` (x, y, z, magnitude; empty = all, session only), `range_g` (`0.5` | `1.5` | `3` | `6`, saved as `movement_range`). `monitor.get` reports `movement`. Movement joins the views with an overview (`movement_overview`, **off by default**, owner brief; only explicit toggles are saved).
- Ambiguity in Flutter: its pane drew only |a| (0–1.5 g, orange). We keep all four traces (x, y, z, |a| − 1 g) because the Rust view already had them, and keep the Flutter colour for the dynamic part.

## 2026-11-21 Feedback layer stack (stage 1: structure; owner brief)
- A session is a **stack of layers** (`nf_core::layers`), always sorted Background (static sound) → Feedback (reward-driven sound: chime, rain, binaural, music) → Guardrail (warning sound). A kind with no layer is not shown; several Feedback and several Guardrail layers are allowed (limit 4 per kind, 8 in total). Each layer has its own settings (`LayerConfig`: sound/output, binaural preset, volume); ids are session-unique and never reused.
- A **protocol is only the template**: `protocol.set`, `protocol.delete` and `layers.reset` seed the stack (`LayerStack::seed`: Background if a background sound is chosen, Feedback unless guard-only, Guardrail if the protocol has a guard lane and the guard is on). After that, edits belong to the session and survive until the next seed. The stack is session state; it is not persisted (the audio settings and the guard switch still are).
- Commands (no new tools): `layers.list`, `layers.add {kind, settings?}`, `layers.remove {id}`, `layers.set {id, settings}`, `layers.reset`, `protocol.recent`, `feedback.setup {open}`. `layers.add/remove/reset` and `feedback.setup` are locked during a session, `layers.set` is live like `audio.set`.
- **Engine mapping (no regression):** the audio / feedback engine still has one slot per kind. The *first* layer of a kind drives `AudioSettings` (and `guard` for Guardrail) after each layer command (`layers::push`); `audio.set` and `guard.set` write back into the first layers (`layers::pull`), so the old path and the stack never disagree. No layer of a kind = silent slot (`background`/`reward` none, guard off). Stage 2 renders the extra layers.
- **Recents:** protocol ids are saved in the settings doc (`recent_protocols`, 6 kept, newest first, 3 shown). A protocol counts as used when a session **starts** with it, not when it is merely opened.
- **UI:** the start screen is a tile grid (1 column below 560 px, 2 below 940 px, else 3) with a Recent row; a tile opens the one generic setup screen (`feedback.setup`, `AppState::feedback_setup`), which shows the stack with a "+ Add layer" menu. Which layer tile is expanded is view chrome.
- Rejected: (1) one setup screen per protocol, since the protocol would then own the layout; (2) fixed Background/Feedback/Guardrail slots stored on the protocol (cannot express two feedback layers); (3) a free-order list with manual sorting (the order is a product rule, so the core keeps it, not the UI); (4) separate `layers.add_background` / `_feedback` / `_guardrail` commands (one `kind` parameter instead); (5) persisting the stack (it is a session edit, and a stale stack would fight the protocol template); (6) making the Guardrail layer carry its own scorer and muffle switch now (they would do nothing until stage 2: the scorer is the AI settings, muffle is the protocol's guard lane).
- Open for stage 2: per-layer thresholds / hold ("8 s in zone"), a per-layer binaural preset for Background, music folder per layer, mixing several layers in `nf_audio::Mixer`, Flutter's choose-sound dialogs.

## 2026-11-23 Layer music settings and volumes (stage 1b: UI + state, engine not wired)
- **Music per layer:** `LayerConfig::Background|Feedback` carry `MusicSettings {folder, min_hz, max_hz, invert, shuffle}` (cutoff 200–8000 Hz, max at least 50 Hz above min, folder ≤1024 bytes). Shown in the tile only when the layer's sound is Music; collapsed sub-line is "<folder> • low-pass a–b Hz". `Background::Music` is a new sound; the mixer stays silent for it until stage 2. `LayerConfig`/`Layer` are no longer `Copy`.
- **`layers.set`/`layers.add` patch** gained `music_folder` ("" clears), `music_min_hz`, `music_max_hz`, `music_invert`, `music_shuffle`; they are errors on a guardrail layer. No new tool.
- **Engine mapping:** the first Feedback layer's folder / range / invert map onto `AudioSettings.music_*` and `music_dir` (`push`/`pull`), so the Sound view and the tile agree. `shuffle`, and everything on a background or second layer, is stored only (stage 2).
- **Volumes:** the *group* volume is the main control and lives in `AudioSettings` (master, background, feedback, guardrail, plus new `intro_volume`, `end_bell_volume`; stored and persisted, not rendered yet). The layer `volume` is now **relative within its group** (default 1.0) and no longer mapped onto the group (before: first layer == group). Its slider is shown only when the group has more than one layer (`LayerStack::shows_volume`). The engine ignores layer volumes until stage 2.
- **Commands:** `volume.set {master, background, feedback, guardrail, intro, end_bell, reset}` (0..=1, all-or-nothing) and query `volume.get` (groups, each layer's volume and `slider_shown`). The speaker dialog sends one `volume.set` per slider release; the settings doc persists them. `AudioSettings` is `serde(default)` so older settings docs still load.
- **No file dialog yet:** `rfd` is not in the tree; the folder is a path field with Load / Clear and a track count (desktop; cached per path). Rejected: adding `rfd` unasked (new dependency, GTK/portal weight, wasm split). Open for Thomas: add it?
- Rejected: one combined slider per layer plus group (two controls for one thing); keeping layer volume == group volume (cannot mix within a group).

## 2026-11-30 Compact layer cards, engine settings, remembered stacks (stage 1c; owner brief)
- **Cards:** a layer card shows one sentence ("Chime when alpha is high for 8 s") and one chip per part: Sound, Sound settings and, except on Background, Engine. A chip opens a dialog for that part only: centered, or a bottom sheet below 560 px. The layer volume stays on the card under the 2026-11-23 rule. This replaces the expandable tile of 2026-11-21.
- **Parts:** Sound = type plus the music folder. Sound settings = only what the sound uses (music: range, invert, shuffle; chime or bowl: tone, repeat; binaural feedback: preset; anything else has none). Each part is drawn by one function (`layer_parts.rs`), used by its dialog and by the full card.
- **Show all details:** `settings.set {show_all_details}`, persisted, **off by default** (owner brief). On = the same parts in place, without chips. The checkbox is on the setup screen and in Settings > Training. Which dialog is open is view chrome.
- **Engine settings per layer** (`EngineSettings`, Feedback and Guardrail): measure, channels (empty = all good channels), trigger above/below, threshold auto or percentile 1..=99 of the baseline, hold 0..=60 s, smoothing 0..=30 s, baseline adaptive/calibration. Measures are limited to what protocols can already score: feedback = alpha, theta, beta, the three ratios and alpha variability (Band Stability); guardrail = delta, beta, AI drowsiness. There is no "tension" score, so none is offered.
- **Stored only (owner brief):** `engine_*` and `chime_*` do not reach the engine or mixer; the dialogs and the command schema say so. The defaults come from the protocol, so the sentence of an unedited layer matches its scoring. An edited one describes the saved setup, not what the session plays. This is a deliberate, temporary exception to "a preference that does nothing is a bug".
- **`layers.set` / `layers.add`** gained `chime_tone`, `chime_repeat` and `engine_measure|channels|trigger|threshold_auto|threshold_percentile|hold_s|smoothing_s|baseline`; they are errors on a background layer. A percentile without `engine_threshold_auto` turns auto off. `layers.list` adds `sentence` and `chips` (English); the UI builds the same texts with Fluent and a test compares the two. No new tool.
- **Stacks are remembered per protocol.** This supersedes "the stack is not persisted" and rejected option (5) of 2026-11-21, because the owner wants the per-layer values persisted and values of extra layers cannot outlive their layers. After `layers.add|set|remove` the whole stack is saved under its protocol (`layer_stacks` in the settings doc, at most 64). `protocol.set` loads it, else seeds the template; `layers.reset` and `protocol.delete` forget it. There is no preference for the old behaviour: `layers.reset` gives the template back. It also stops a session length choice (a `protocol.set`) from dropping the edits.
- **No fight with the template:** what the engine slots carry (the first layers' sound, preset and music, and the guard switch) still comes from `AudioSettings` / `guard` through `pull` after loading. Those stay shared between protocols; everything else is per protocol. A later edit of a custom protocol does not change its remembered stack.
- **Damaged saved stacks** lose only the unusable entries or layers, never the other settings.
- **Fix:** `audio.set` allows cutoffs outside a layer's 200–8000 Hz; the layer range is now checked only when a patch edits it. Before, such a value made every `layers.set` on that layer fail.
- Rejected: saving only the new fields by position (extra layers would lose theirs); one stack shared by all protocols (fights the template); separate drawing code for the full cards (the modes would drift apart).

## 2026-12-05 Advanced toggle on the session setup (owner brief)
- **`settings.set {advanced_setup}`**, persisted, **off by default**. The checkbox "Advanced" is at the top right of the setup screen, in the row under the top bar (right of the speaker button), and in Settings > Training.
- **Off:** the protocol tile decides the engine. Cards show only the Sound and Sound settings chips; the engine is a read-only line ("Engine: Alpha up, all good channels": measure, trigger above = up / below = down, channels or "all good channels"). No Engine chip or dialog; an open Engine dialog closes when Advanced goes off. "Show all details" is hidden and has no effect (its stored value stays).
- **On:** as before (stage 1c): Engine chip and dialog, "Show all details".
- **UI only.** The rule "Show all details only inside Advanced" lives in core (`UserSettings::all_details_shown`). Commands, MCP and the CLI read and set every field (`engine_*`, `protocol.set`, `show_all_details`) whatever `advanced_setup` says; nothing is refused.
- The setup screen had no protocol or engine switch other than the Engine chip, so "no switching when off" needed no further change; a protocol is still switched by going back to the tiles.
- Rejected: refusing `engine_*` in commands when Advanced is off (the brief: MCP and the CLI set everything); clearing `show_all_details` when Advanced goes off (two settings, each remembered).
