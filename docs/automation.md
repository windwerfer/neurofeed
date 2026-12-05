# Automation: `neurofeed-cli` and MCP

Everything NeuroFeed can do is a **command** in the nf-core registry (dotted
ids such as `device.connect`, `feedback.start`). `neurofeed-cli` runs those
commands from a shell, a script, or an agent. Every subcommand uses the same
dispatcher (`nf_mcp::NfMcp::call`), so the CLI, the JSON-lines server and the
MCP server behave the same way.

It can drive one of two targets:

- **headless** (default): the process owns its own Session. That means
  simulators, plus Muse BLE and Crown OSC on desktop. Use it for tests and CI.
- **`--bridge`**: drives the *running* desktop app over loopback, and adds
  the `screenshot` and `ui_inspect` tools. Use it to see what the user sees,
  or to test a real headset in the window.

The web and Android builds have no control channel (see [Android](#android)).
Design rationale: [design-mcp-core.md](design-mcp-core.md).

## Build and run

```sh
cargo build --release -p neurofeed-cli     # -> target/release/neurofeed-cli (+ neurofeed-mcp alias)
target/release/neurofeed-cli --help
```

```text
neurofeed-cli [GLOBAL FLAGS] <SUBCOMMAND>
  list [GROUP]            commands (id, label, group, read_only, enabled, disabled_reason)
  describe <ID>           one command with its params JSON Schema
  run <ID|TOOL> [JSON]    a command (dotted id) or a tool (status, bands_get, screenshot, ...)
  batch <FILE|->          steps atomically, rolled back on failure
  serve                   JSON lines on stdin/stdout
  mcp                     MCP server over stdio

  --device ID     connect at start: sim:muse_s (default), sim:muse2, sim:athena, sim:crown,
                  muse:<ble-id>, crown:<id> (real devices are scanned for first, up to 8 s), or none
  --no-hardware   simulators only (no Bluetooth, no UDP 9000)
  --manual-clock  time moves only via clock_advance (deterministic)
  --db PATH       SQLite history (default: in memory; or NF_DB)
  --bridge [FILE] drive the running app (FILE defaults to NF_BRIDGE_FILE or the data dir's
                  bridge.json); --device/--db/--manual-clock are then ignored
```

Results are JSON on stdout. Errors are JSON on stderr as
`{"error": "...", "invalid": bool}`. The exit code is 1 when a command failed
(state unchanged) and 2 for invalid input (an unknown command, bad params,
usage). The `neurofeed-mcp` binary is the same program with `mcp` as its
default subcommand. It is kept so that existing client configs still work.

A headless one-shot `run` starts from a fresh session each time. To get a
sequence with data in between, use `batch`, `serve`, or `mcp`, and advance
time with `clock_advance` (or let the wall clock run).

## Examples (verified)

```sh
$ neurofeed-cli --no-hardware run status
{ "device": "sim:muse_s", "faults": [], "paused": false, "revision": 2,
  "scale": "absolute", "sidebar_open": true, "time": 0.00047, "view": "bands" }

$ neurofeed-cli --no-hardware --device none run device.connect '{"id":"sim:athena"}'
{ "ok": true }

$ neurofeed-cli --no-hardware describe sim.fault.add   # params_schema; kind: disconnect|movement|blink|...

$ echo '[{"id":"view.set","params":{"view":"psd"}},{"id":"device.connect","params":{"id":"sim:nope"}}]' \
    | neurofeed-cli --no-hardware batch -
{"error":"step 1 failed: device: unknown simulator `sim:nope`; have sim:muse_s, sim:muse2, sim:athena, sim:crown; applied 1, not run 0, rolled back","invalid":false}
# exit 1; view.set was rolled back
```

`batch` takes `[{"id","params"}, ...]` or `{"steps": [...]}`. Which commands
can be rolled back, and the limits on that: [batch-limits.md](batch-limits.md).

### `serve`: JSON lines

The request is `{"id", "method", "params"}`. The method is a command id or a
tool name. The reply is `{"id", "ok": true, "result"}` or
`{"id", "ok": false, "error", "invalid"}`, one line per request, in order.
A full simulated session (fit check → calibration → training → EDF export),
input on stdin:

```text
{"id":1,"method":"feedback.start","params":{"minutes":1}}
{"id":2,"method":"clock_advance","params":{"seconds":5}}
{"id":3,"method":"calibration.start","params":{"anyway":true}}
{"id":4,"method":"clock_advance","params":{"seconds":130}}
{"id":5,"method":"feedback.status"}
{"id":6,"method":"recording_export","params":{"format":"edf","path":"/tmp/nf-demo.edf"}}
{"id":7,"method":"nope.cmd"}
```

`neurofeed-cli --no-hardware --manual-clock serve` answers:

```text
{"id":1,"ok":true,"result":{"ok":true}}
{"id":2,"ok":true,"result":{"time":5.0}}
{"id":3,"ok":true,"result":{"ok":true}}
{"id":4,"ok":true,"result":{"time":135.0}}
{"id":5,"ok":true,"result":{"phase":{"phase":"ended"},"played_s":60,"minutes":1,"fit":{...},...}}
{"id":6,"ok":true,"result":{"bytes":227696,"extension":"edf","format":"edf","path":"/tmp/nf-demo.edf"}}
{"error":"unknown command `nope.cmd`","id":7,"invalid":true,"ok":false}
```

`feedback.status` reports `phase`: `idle`, `fit_check`, `calibrating`,
`playing` (or `paused`), then `ended`. End a `feedback.start` you began with `feedback.stop`.

A session never ends by itself on a link loss
([.ai/contracts/feedback-disconnect.md](../.ai/contracts/feedback-disconnect.md)).
When data stops it is `paused` (reason `disconnected`) and silent, and
auto-reconnect looks for the same device. After 15 s `feedback.status` shows
`"reconnect_prompt": true` (with `link_lost_s`) and the event `reconnect_prompt`
fires. Answer with `feedback.keep_waiting` or `feedback.stop`. While a session
is open, `device.connect` accepts only the session's own device, and
`device.disconnect` is refused unless you pass `{"end_session": true}`. That
ends the session normally (summary, saved recording), then disconnects.

Simulator faults (headless only): `sim.fault.add {"kind":"disconnect","duration_s":3}`
returns `{"ends":3.0,"id":1}`. After that, `device.status` shows
`"link":{"state":"lost","reason":"simulated disconnect"}`. `sim.fault.clear`
removes all faults, and `sim.fault` lists them. The kinds are `disconnect`,
`movement`, `blink`, `clench`, `noise`, `spikes`, `glitch` and `out_of_range`.

### Long jobs: progress and cancel

`job.start {"command", "params"}` runs `history.import`, `history.export`,
`recording.export`, `ai.install` or `ai.load` in the background. The inner
`params` are exactly those of `command_run`; they are parsed and the inner
command's `enabled` check runs up front, so a refusal starts nothing. The
reply is the job: `{id, command, label, state, progress, started_s,
finished_s, error}`. `state` is `running`, `done`, `failed` or `cancelled`;
`progress` is 0..1 (null for `ai.load`, which reports no progress).

- `job.status {"id"}` returns `{job, result}`. Once the job is `done`,
  `result` is the wrapped command's reply, the same as its `command_run`.
  `job.status` without `id` lists every job, without results. The last 8
  finished jobs are kept.
- `job.cancel {"id"}` stops a running job. Nothing is saved or changed:
  an import is stored only when its job finishes, and a cancelled AI install
  deletes its partial file and keeps an earlier installed copy. Cancelling a
  finished or unknown job is an error.
- Events: `job_started`, `job_progress` (each further tenth), `job_finished`
  (with `state`, and `error` if it failed).
- At most 4 jobs run at once, and only one AI job. `job.start` and
  `job.cancel` are refused inside `command_batch`.
- Who does the work: with `--manual-clock` the session steps each job on
  every 0.1 s of `clock.advance`, so runs are deterministic. With the wall
  clock (and in the desktop app) jobs run on worker threads and ticks only
  collect the result. AI install and load always run in the model runtime.

Verified (`neurofeed-cli --no-hardware --manual-clock serve`, after 120 s of
recording; base64 shortened):

```text
{"id":4,"method":"job.start","params":{"command":"recording.export","params":{"format":"edf"}}}
{"id":5,"method":"clock_advance","params":{"seconds":0.1}}
{"id":6,"method":"job.status","params":{"id":1}}
{"id":7,"method":"clock_advance","params":{"seconds":0.1}}
{"id":8,"method":"job.status","params":{"id":1}}
{"id":9,"method":"job.start","params":{"command":"view.set","params":{"view":"psd"}}}
{"id":10,"method":"job.cancel","params":{"id":1}}

{"id":4,"ok":true,"result":{"command":"recording.export","error":null,"finished_s":null,"id":1,"label":"Export recording","progress":0.0,"started_s":120.0,"state":"running"}}
{"id":5,"ok":true,"result":{"time":120.1}}
{"id":6,"ok":true,"result":{"job":{...,"progress":0.5,"state":"running"},"result":null}}
{"id":7,"ok":true,"result":{"time":120.2}}
{"id":8,"ok":true,"result":{"job":{...,"progress":1.0,"state":"done"},"result":{"base64":"MCAg...","bytes":...,"extension":"edf","format":"edf"}}}
{"error":"invalid arguments: `view.set` cannot run as a job; job commands: history.import, history.export, recording.export, ai.install, ai.load","id":9,"invalid":true,"ok":false}
{"error":"invalid arguments: job 1 already finished (done)","id":10,"invalid":true,"ok":false}
```

## The live app (`--bridge`)

1. Start the app with the bridge on: `NF_BRIDGE=1 target/release/neurofeed-egui`,
   or toggle Settings → About → **Agents**. The app listens on
   `127.0.0.1:<random port>`. It writes `{"addr", "token", "pid"}` (mode 0600)
   to `NF_BRIDGE_FILE` if set, or otherwise to:
   - Linux: `$XDG_DATA_HOME/neurofeed/bridge.json` (`~/.local/share/neurofeed/bridge.json`)
   - macOS: `~/Library/Application Support/NeuroFeed/bridge.json`
   - Windows: `%APPDATA%\NeuroFeed\bridge.json`
2. Use `neurofeed-cli --bridge [FILE] <subcommand>`. The client reads that
   file, connects, and sends the token first. Never print or paste the token.

```text
$ neurofeed-cli --bridge run device.connect '{"id":"sim:muse_s"}'
{ "ok": true }
$ neurofeed-cli --bridge run screenshot '{"path":"/tmp/nf-shot.png"}'
{ "height": 700, "mime": "image/png", "path": "/tmp/nf-shot.png", "width": 1100 }
$ neurofeed-cli --bridge run ui_inspect      # widget tree: role, label, value, rect (points)
```

With a real Muse: run `device.dialog {"open":true}` (it watches Muse BLE and
Crown OSC until `{"open":false}`), or `device.scan {"seconds":8}`. Then use
`device_list`; real ids are `muse:<ble id>` and `"simulated": false`. Then
call `device.connect {"id":"muse:..."}`. Scan failures appear in
`device.status` under `provider_errors`.

The last real device that streamed is remembered (`settings.get` →
`last_device`). While nothing is connected, the app scans in short bursts
(6 s every 30 s, every 2 min after 5 min) and reconnects that device only.
Other devices always need `device.connect`. `device.disconnect` turns this
off until the next connect or app start. `device.status` shows `scan_mode`
(`dialog`, `background`, `timed`, `idle`) and `auto_reconnect`
(`target`, `suspended`, `searching`, `attempts`, `next_scan_in_s`). Contract:
[.ai/contracts/device-autoconnect.md](../.ai/contracts/device-autoconnect.md).

A `screenshot` `path` is written by the CLI process, not by the app. The
screenshot times out after 5 s, and any other bridge reply after 30 s.

### UI layout

`settings.set {"layout":"compact"}` forces the phone layout on any window: in
portrait a compact top bar, a `☰` navigation drawer and a full-screen Device
sheet; in landscape monitor screens are immersive (graph only). `"regular"`
forces sidebar + top bar. `"auto"` (default) switches below 600 px width on
desktop, and by orientation on phones. Start the desktop app with
`NF_WINDOW=400x850` (or `850x400`) to get a phone-sized window, then combine with
`screenshot` to capture each mode.

### Monitors (time viewport)

Every live graph has a viewport in the core. In Follow the right edge is the
newest data. In Inspect the right edge is frozen at `end_s` (session seconds).

```sh
neurofeed-cli run monitor.get                                    # window, mode, start_s/end_s, presets, min/max per monitor
neurofeed-cli run monitor.viewport '{"monitor":"bands","window_s":60}'   # saved per monitor
neurofeed-cli run monitor.zoom '{"monitor":"bands","factor":2,"focal":0.5}'  # pinch / Ctrl+wheel
neurofeed-cli run monitor.pan '{"monitor":"bands","seconds":-10}'        # drag; enters Inspect
neurofeed-cli run monitor.viewport '{"monitor":"bands","mode":"follow"}'
neurofeed-cli run monitor.display '{"electrodes":["AF7","AF8"],"hidden_bands":["gamma"]}'
neurofeed-cli run scale.set '{"scale":"relative"}'                       # dB | % (saved)
neurofeed-cli run monitor.raw '{"mode":"scroll","scale":"100"}'           # Raw EEG: sweep|scroll, auto|50|100|200 µV (saved)
neurofeed-cli run monitor.raw '{"electrodes":["TP9","TP10"]}'             # shown panes (empty = all; session only)
neurofeed-cli run monitor.movement '{"traces":["magnitude"],"range_g":"3"}'  # Movement: x|y|z|magnitude (empty = all; session only), ±0.5|1.5|3|6 g (saved)
neurofeed-cli run monitor.overview '{"monitor":"movement","on":true}'      # Movement minimap (off by default, saved)
```

PSD (display only; analysis exclusions still apply):

```sh
neurofeed-cli run monitor.psd '{"range":"100","electrodes":["AF7","AF8"]}'  # 0–60|0–100 Hz, average of (saved)
neurofeed-cli run monitor.viewport '{"monitor":"psd","window_s":8}'        # epoch 2|4|8 s; mode follow|inspect, end_s
neurofeed-cli run psd.average '{"window_s":4,"end_s":120}'                  # Welch: linear mean over eligible selected pads, then dB
```

Histogram, Spectrogram and the overview timeline (display only; exclusions apply):

```sh
neurofeed-cli run monitor.histogram '{"range":"200","electrodes":["AF7","AF8"]}'  # ±50|100|200 µV, pads pooled (saved)
neurofeed-cli run monitor.viewport '{"monitor":"histogram","window_s":8,"mode":"inspect","end_s":120}'  # epoch 2|4|8 s
neurofeed-cli run histogram.get '{"seconds":4,"end_s":120}'                # per channel + "pooled" (display selection)
neurofeed-cli run monitor.spectrogram '{"electrodes":["AF7","AF8"]}'       # averaged pads (linear power, then dB)
neurofeed-cli run monitor.spectrogram '{"db_min":-20,"db_max":30}'          # lock the colour range; '{"auto":true}' unlocks
neurofeed-cli run monitor.viewport '{"monitor":"spectrogram","window_s":120}'  # 10|20|30|120|300 s, zoom 5..300 s
neurofeed-cli run spectrogram.get '{"seconds":60,"max_hz":60}'             # averaged selection; '{"channel":"AF8"}' = one pad
neurofeed-cli run monitor.overview '{"monitor":"bands","on":true}'          # per view: bands|raw_eeg|histogram|psd|spectrogram
neurofeed-cli run monitor.pan '{"monitor":"bands_overview","seconds":-60}'  # an overview's own pan/zoom
neurofeed-cli run monitor.viewport '{"monitor":"bands_overview","window_s":600}'  # overview span (in-graph menu)
neurofeed-cli run monitor.bookmark_add '{"monitor":"bands"}'               # bookmark the shown window → {"id":n}
neurofeed-cli run monitor.bookmark_go '{"monitor":"bands","id":1}'          # that window length, Inspect at its end
neurofeed-cli run monitor.bookmark_remove '{"monitor":"bands","id":1}'
```

Bookmarks are session-local (never saved), at most 8 per view (oldest dropped; a
duplicate within 0.5 s returns the existing id), cleared on connect/disconnect, and
listed in `monitor.get` under `bookmarks` with `available` (false once the window is
older than the view's retained data; `monitor.bookmark_go` then errors instead of
jumping). An explicit host Follow (`monitor.viewport` mode follow) also returns that
view's overview to Follow; the overview is widened to at least 1.5× a larger host
window. Panning only the overview keeps it independent until the next Follow.

Histogram pooling: every valid sample of every selected eligible pad, each pad's
window mean removed; waveforms are never averaged (anti-phase pads would cancel).
Overview defaults: on for PSD and Spectrogram, off elsewhere; `monitor.get` lists
`overview`. Overview viewports: `"bands_overview"`, `raw_overview`,
`histogram_overview`, `psd_strip` (PSD), `spectrogram_overview`; each only moves its own view.

Analysis exclusion (global: feedback and every derived graph/endpoint;
`raw.get`, recordings, exports and streaming keep all channels):

```sh
neurofeed-cli run analysis.get                                             # per channel: excluded, remembered, eligible; restored; hint
neurofeed-cli run analysis.exclude '{"channel":"AF7","confirm":true}'       # session only; confirm is required
neurofeed-cli run analysis.exclude '{"channel":"AF7","confirm":true,"remember":true}'  # + remembered for this device id
neurofeed-cli run analysis.include '{"channel":"AF7"}'                     # immediate; forgets a remembered exclusion
neurofeed-cli run analysis.hint_dismiss                                    # contact-quality hint off for this connection
neurofeed-cli run analysis.ack_restored                                    # hide the "restored" notice
```

Derived endpoints and exclusion: `bands.get` (excluded channel: `{"excluded":true}`, no
values), `psd.get` / `psd.average` / `histogram.get` (excluded left out, listed under
`excluded`), `spectrogram.get` (error for an excluded channel; the average leaves excluded pads out of every column, old ones included), `features.get`
(eligible usable pads only), `signal.status` (per pad `excluded`), AI scoring
(`blocked_reason` in `ai.status` when a model input channel is excluded; no windows are
scored, the model's channel schema never changes). Raw endpoints: `raw.get`,
recordings/exports, LSL/OSC streaming: unchanged.

Monitor ids are `bands`, `raw_eeg`, `spectrogram`, `heart_overview`, `heart_detail`,
`movement` (the 5 min accelerometer ring, 15 s … 5 min windows), `psd` (epoch), `psd_strip` (its overview), `histogram` (epoch) and the
overviews `"bands_overview"`, `raw_overview`, `movement_overview`, `histogram_overview`, `spectrogram_overview`. Bands and Raw EEG draw from this viewport (Raw EEG: the 5 min signal ring; sweep while following, a time-ordered hold in Inspect) (the other screens follow
in later milestones). Zoom keeps the time under `focal` (0 = left edge, 1 = right
edge) in place. Zooming at the right edge keeps Follow, while any other focal point
enters Inspect. The window is clamped to the monitor's range (Bands 5 s to 30 min)
and the right edge to the available data. In the app, a drag pans, a pinch or
Ctrl/Cmd+wheel zooms at the pointer, the wheel pans (vertical only while inspecting)
and a double-click returns to Follow.
`settings.set {"language":"de"}` switches the UI to German (`"en"`, or
`"auto"` = system locale, the default); tool and CLI output stay English.
Contract: [.ai/contracts/i18n.md](../.ai/contracts/i18n.md). Contract:
[.ai/contracts/ui-layout.md](../.ai/contracts/ui-layout.md).

### Session layers

`layers.list` returns the session's layers with a plain `sentence` and the
`chips` of each card. `layers.set {"id":2,"settings":{...}}` changes one layer
(`layers.add` takes the same `settings`):

| Fields | Layers | Used in sessions |
|---|---|---|
| `sound` / `output`, `binaural` / `guard_sound` | background / feedback / guardrail | first layer of each kind (background `music` is silent) |
| `music_folder`, `music_min_hz`, `music_max_hz`, `music_invert` | background, feedback | first feedback layer |
| `volume`, `music_shuffle` | all / background, feedback | stored only |
| `chime_tone`, `chime_repeat` | feedback, guardrail | stored only |
| `engine_measure`, `engine_channels`, `engine_trigger`, `engine_threshold_auto`, `engine_threshold_percentile`, `engine_hold_s`, `engine_smoothing_s`, `engine_baseline` | feedback, guardrail | stored only |

"Stored only" means saved but without effect on a session yet; the `sentence`
describes the saved setup. Edits are remembered per protocol until
`layers.reset`. `settings.set {"advanced_setup":true}` turns on the setup
screen's Advanced mode (Engine chip and dialog, "Show all details"; off by
default). `settings.set {"show_all_details":true}` then shows every setting
on the cards instead of chips. Both only change the UI: commands set every
field (`engine_*`, `protocol.set`) whatever they say.

### HR + SpO2 (optics)

Muse 2 / Muse S Classic (and `sim:muse`, `sim:muse2`, `sim:muse_s`) stream
three Classic PPG channels (`ambient`, `infrared`, `red`) at 64 Hz, 6 samples
per packet per channel. Crown has no optics. Muse S Athena (`sim:athena`)
streams a separate 16-lane optical ring (default preset `p1041`, 64 Hz) and
never feeds Classic PPG / HR / SpO2: `hr.get`, `spo2.get`, `ppg.get` and
`heart.get` are disabled with a reason; the HR+SpO2 view explains that pulse
and SpO2 are Classic-only. Use the Optics page and `optics.get` instead.

Two separate in-memory stores (no disk paging yet):

- **1 Hz summary**, one hour: one HR and one SpO2 estimate per second while
  a pulse is found (`hr.get` / `spo2.get` `history`: `[time, value,
  confidence]`). Missing seconds are gaps, never zeros or repeats.
  Estimates below `min_confidence` (HR 0.6, SpO2 0.1) are not drawn and
  not averaged. SpO2 is an **uncalibrated** ratio-of-ratios estimate
  (`110 − 25·R`); neither value is a medical measurement.
- **Raw PPG detail**, 5 min at the native rate for every optical channel
  (3 × 300 s × 64 Hz × 4 B = 230 400 B on a Muse), time-stamped segments
  (a gap starts a new segment; the estimator never reads across one).

Means: the plain mean of the reliable 1 Hz estimates, each counted once —
over the retained hour, or while a recording runs (manual or feedback
auto-recording) over that recording so far (running sum/count, reset on
every start, dropped on stop; a new device starts empty). Pause freezes the
view (`view_time`) only; acquisition, estimates and means continue.

```text
heart.get {"time_s"?}        current HR/SpO2, means {scope: hour|recording},
                             timeline + pulse viewports, raw detail span/bytes,
                             cursor read-out at time_s (nearest within 1 s)
ppg.get {"seconds"? ≤ 60, "end_s"?}   raw counts per channel + segments [{t0, n}]
monitor.heart {"waveform": bool}      show the pulse waveform (saved, default on)
```

### Athena optics

`sim:athena` and a connected Muse S Athena emit `OpticsPacket`s (ADC counts,
lane labels `ambient` / `infrared` / `red` / `opt3`…`opt15` — names, not
wavelengths). A 5 min ring is kept in memory, like Raw EEG. Recording writes
NFEDBIN tag 14 only while Record or training is on.

```text
optics.get {"seconds"? ≤ 60, "end_s"?}   raw counts per lane of the 5 min ring
optics.preset.get                        current preset, lanes, saved setting
optics.preset.set {"preset"}             p1041 (16), p1044 (8), p1045 (4), …
monitor.optics {"mode"?, "lanes"?}       sweep/scroll; shown lanes (empty = all)
```

Viewports: `optics` (2/4/8/10 s, default 8 s, like Raw) and `optics_overview`
(off by default). Same Follow / Inspect, sweep, and graph-only phone landscape
rules as Raw EEG.

Viewports: `heart_overview` (timeline, 60 s … 1 h, default 5 min) and
`heart_detail` (pulse waveform, 2 … 60 s, default 10 s, inside the 5 min raw
detail). They are linked inside this view: the timeline's shade is the
waveform window (`monitor.pan`/`monitor.zoom` on `heart_detail` keep it in
view; `heart_detail` Follow re-engages the timeline's Follow), and
`monitor.bookmark_add`/`go`/`remove` work on `heart_detail`. The waveform
sweeps like Raw EEG while following; leaving Follow (Inspect, drag, wheel,
zoom) freezes on the current pass, which may end up to one window past the
newest sample (`heart_detail` `end_s`); its blank right part fills with new
real samples. `monitor.overview`
does not apply here (use `monitor.heart`).

## MCP clients

`neurofeed-cli mcp` speaks MCP over stdio (server name `neurofeed`). Point the
client at the **built binary**. The first `cargo run --release` compile takes
minutes and usually exceeds a client's startup timeout. Use `cargo run` only
when you are changing the server itself.

Cursor reads `.cursor/mcp.json` (not committed; create it locally):

```json
{ "mcpServers": { "neurofeed": {
    "command": "${workspaceFolder}/target/release/neurofeed-cli", "args": ["--bridge", "mcp"] } } }
```

Claude Code:

```sh
claude mcp add neurofeed -- "$PWD/target/release/neurofeed-cli" --bridge mcp
claude mcp add neurofeed-headless -- "$PWD/target/release/neurofeed-cli" --no-hardware --manual-clock mcp
```

Any stdio host uses the generic `mcpServers` shape. [`.ai/mcp.json`](../.ai/mcp.json)
is the `cargo run` variant:

```json
{ "mcpServers": { "neurofeed": {
    "command": "cargo",
    "args": ["run", "-q", "--release", "-p", "neurofeed-cli", "--bin", "neurofeed-cli", "--", "--bridge", "mcp"] } } }
```

Grok reads `.grok/config.toml` (the same `cargo run`, with `startup_timeout_sec = 180`).

### Tools

| Tool | Args | Notes |
|---|---|---|
| `command_list` | `{group?}` | the catalog; do not invent ids |
| `command_describe` | `{id}` | metadata plus `params_schema` (JSON Schema); no output schema yet |
| `command_run` | `{id, params?}` | any command |
| `command_batch` | `{steps:[{id,params?}]}` | atomic, rolled back on failure |
| `status` | `{}` | `app.status`, including `revision` (bumped on every change) |
| `bands_get` | `{scale?: absolute\|relative}` | latest band powers per channel |
| `device_list` | `{}` | simulators and real devices found |
| `clock_advance` | `{seconds}` | 0 < s ≤ 3600; runs the pipeline |
| `recording_export` | `{format: nfed6\|raw_body\|edf\|pdf, start?, path?}` | with `path` it writes the file and returns `{path, bytes}`; otherwise base64 |
| `screenshot` | `{path?}` | bridge only: a PNG image, or written to `path` |
| `ui_inspect` | `{}` | bridge only: the accessibility widget tree |

Verified exchange (`neurofeed-mcp --no-hardware --manual-clock`):

```text
>> {"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"command_run","arguments":{"id":"device.connect","params":{"id":"sim:crown"}}}}
<< {"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"{\"ok\":true}"}],"isError":false}}
>> {"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"clock_advance","arguments":{"seconds":2}}}
<< {"jsonrpc":"2.0","id":4,"result":{"content":[{"type":"text","text":"{\"time\":2.0}"}],"isError":false}}
>> {"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"nope","arguments":{}}}
<< {"jsonrpc":"2.0","id":7,"error":{"code":-32602,"message":"unknown tool `nope`"}}
>> {"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"status","arguments":{"x":1}}}
<< {"jsonrpc":"2.0","id":8,"error":{"code":-32602,"message":"unknown argument `x` for status"}}
```

Errors: an unknown tool, an unknown argument, or a missing required string
argument gets JSON-RPC **-32602**. A command that fails, including an unknown
command id or bad `params`, returns a result with `isError: true` and a
message, and leaves the state unchanged. Panics are caught per call and the
session survives.

## Android

The phone build has no bridge or control channel. To debug BLE there, run
`adb logcat` and filter for `btleplug`, `droidplug` and `neurofeed`. Check
first whether the same headset connects in the desktop app. If it does, the
fault is on the phone (permissions, droidplug), not in the Muse decode.

## Troubleshooting

- `--bridge`: "No such file" or "connection refused": the app is not running
  with the bridge on, or it was restarted and the file is stale. Restart it
  with `NF_BRIDGE=1`, or pass the right `FILE` (or `NF_BRIDGE_FILE`).
- The client times out at startup: use the built binary, not `cargo run`.
- A headless start hangs for about 8 s: `--device muse:...` scans first. Use
  `--no-hardware` for simulator-only runs, so there is no Bluetooth and no
  UDP 9000.
- No Muse found on Linux: check that BlueZ is running, that `rfkill` does not
  block it, and that `bluetoothctl scan on` sees the headset. Then try
  `device.scan` followed by `device_list`. The scan runs on every adapter.
  It lists a device when its name starts with "Muse" (any case) or when it
  advertises the Muse service 0xFE8D (shown as "Muse" until the name
  arrives). RSSI is optional. A device BlueZ had cached before the scan
  started, and that reports no RSSI, is treated as not nearby. A headset
  drops off the list 10 s after its last advertisement. A Muse that is
  connected (to the phone, say) does not advertise.
- See every advertisement: start the desktop app with `RUST_LOG=nf_device=debug`. Each poll
  logs `BLE adv id=... name=... rssi=... muse_service=... -> listed|ignored`.
  Adapter, scan and connect failures appear in `device.status` under
  `provider_errors`.
- Connect fails with "not seen in a 4 s rescan": muse-rs cannot reuse the
  scan's peripheral, so connecting rescans for 4 s and picks the selected
  BLE id. Keep the headset on and close by, and make sure nothing else is
  connected to it.
- The Muse is not found after the app was killed or crashed: the headset can
  still believe it is connected, so it does not advertise. The next scan
  disconnects a Muse that BlueZ still holds without a NeuroFeed link. If that
  does not help, run `bluetoothctl disconnect <addr>`, or power-cycle the
  headset (hold the button until the lights go off, then turn it on). A normal
  window close or Ctrl-C disconnects first, waiting at most 10 s.
- A simulator connected at start: only with `NF_DEVICE=sim:...`, `NF_DEMO`,
  `NF_VIEW`, the web build, or the CLI's default `--device sim:muse_s`. The
  desktop app reconnects only the remembered real device.
- Port 9000 already in use (Crown OSC): another NeuroFeed instance is
  running. Use `--no-hardware`.
