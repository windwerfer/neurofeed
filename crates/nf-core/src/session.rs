//! The Session: single owner of state; the only way to change it.

mod ai_glue;
mod jobs_glue;
mod layers_glue;

use crate::command::{find, Command, CommandSpec, Query, Request, SPECS};
use crate::feedback::{Change, Observation, Phase};
use crate::recording::{base64, export, Finished, Recorder};
use crate::signal::{mains_name, Signal, SPEC_HOP_S};
use crate::state::{AppState, BandScale, View};
use crate::{CoreError, Reply};
use nf_sim::SimProvider;
use nf_types::{AccelPacket, Band, DeviceInfo, DeviceProvider, DeviceSource, EegPacket, LinkState, OpticsPacket, PpgPacket};

/// One poll of the device: EEG, optical, accelerometer.
/// Longest raw PPG slice one `ppg.get` returns (bounded output).
pub const PPG_GET_MAX_S: f64 = 60.0;

fn mean_json(o: &crate::optics::Optics, s: crate::optics::Series) -> serde_json::Value {
    let m = o.mean(s);
    json!({ "value": m.value(), "count": m.count })
}

/// Data range of the HR timeline (the 1 Hz summary) and of the pulse
/// waveform (the raw 5 min detail), ending at the presented "now". The
/// waveform sweeps like Raw EEG, so a frozen pass may end up to one window
/// past the newest sample (blank, filled by later real samples).
fn heart_span(id: crate::monitor::MonitorId, o: &crate::optics::Optics, now: f64, window_s: f64) -> crate::monitor::Span {
    let newest = o.view_time.or(o.time).unwrap_or(now);
    let oldest = match id {
        crate::monitor::MonitorId::HeartDetail => o.wave_span().map_or(newest, |w| w.0),
        _ => {
            let est = o.hr.front().map(|e| e.time).into_iter().chain(o.spo2.front().map(|e| e.time)).reduce(f64::min);
            est.into_iter().chain(o.wave_span().map(|w| w.0)).reduce(f64::min).unwrap_or(newest)
        }
    };
    let mut span = crate::monitor::Span::new(oldest.min(newest), newest);
    if id == crate::monitor::MonitorId::HeartDetail {
        span.ahead_s = window_s.max(0.0);
    }
    span
}

type Polled = (Vec<EegPacket>, Vec<PpgPacket>, Vec<AccelPacket>, Vec<OpticsPacket>);
use serde::Serialize;
use serde_json::json;

/// Pipeline step used by `clock_advance`.
const STEP_S: f64 = 0.1;
const MAX_ADVANCE_S: f64 = 3600.0;
const MAX_EVENTS: usize = 1000;
/// How long the shells wait for devices to disconnect on app exit.
pub const SHUTDOWN_TIMEOUT_S: f64 = 10.0;

/// Things that happened; drained by UI/MCP.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    ViewChanged {
        view: View,
    },
    Connected {
        id: String,
    },
    /// Transport state of the connected device changed.
    LinkChanged {
        link: nf_types::LinkState,
    },
    Disconnected {
        id: String,
    },
    /// Background reconnect tried the remembered device (`error` if opening failed).
    AutoReconnect {
        id: String,
        error: Option<String>,
    },
    Paused {
        paused: bool,
    },
    ScaleChanged {
        scale: BandScale,
    },
    RecordingStarted {
        device: String,
    },
    RecordingStopped {
        duration: f64,
        eeg_samples: u64,
        reason: String,
    },
    MainsChanged {
        applied: String,
        detected: String,
    },
    /// Feedback phase changed.
    Feedback {
        phase: Phase,
    },
    /// Play the reward chime.
    Chime,
    /// Play the guard warning sound.
    GuardChime,
    /// The device has been gone for `feedback::RECONNECT_PROMPT_S` during a
    /// session: ask the user to keep waiting or end it.
    ReconnectPrompt,
    /// A finished recording was saved to history.
    SessionSaved {
        id: u64,
    },
    StoreError {
        message: String,
    },
    /// `job.start` accepted a job.
    JobStarted {
        id: u64,
        command: String,
    },
    /// A job passed another tenth of its work.
    JobProgress {
        id: u64,
        progress: f64,
    },
    /// A job finished: done, failed (with `error`) or cancelled.
    JobFinished {
        id: u64,
        command: String,
        state: crate::jobs::JobState,
        error: Option<String>,
    },
}

/// `wall_clock_unix_ms` of `recording.start` / `feedback.start`.
fn check_wall_clock(wall_clock_unix_ms: Option<f64>) -> Result<(), CoreError> {
    if wall_clock_unix_ms.is_some_and(|t| !t.is_finite() || t < 0.0) {
        return Err(CoreError::InvalidArgs("wall_clock_unix_ms must be a finite, non-negative Unix time".into()));
    }
    Ok(())
}

/// Simulator faults (`sim.fault`).
#[derive(Clone, Default)]
struct Fault {
    bad: Vec<usize>,
    dropout: bool,
    motion: bool,
    blink: bool,
    clench: bool,
    drowsy: bool,
}

/// Data older than this counts as no data (disconnect grace starts).
const STALE_S: f64 = 1.5;
/// Pad pairs the reward uses (legacy target electrodes); else all pads.
const TARGET_PADS: [[&str; 2]; 2] = [["AF7", "AF8"], ["PO3", "PO4"]];
/// Fault artifact: 200 µV at 3 Hz (pad quality 0).
const FAULT_UV: f64 = 200.0;

/// A pad with out-of-range samples scores 0 for this long (one band window).
const OOB_HOLD_S: f64 = 2.0;
/// A Crown quality frame counts for this long (it arrives about once a second).
const CROWN_Q_MAX_AGE_S: f64 = 1.5;

/// Data-path state that is not plain `AppState` (cloned for batch rollback).
#[derive(Clone, Default)]
struct Live {
    signal: Option<Signal>,
    /// Session time of the next crash-recovery checkpoint.
    next_checkpoint: f64,
    /// Per channel: last session time a NaN / inf / beyond-ADC sample arrived.
    oob: Vec<f64>,
    next_fault: u32,
    /// Latest Crown-reported pad quality (0..=1 per pad) and its time.
    crown_q: Option<(Vec<f64>, f64)>,
    side: Option<crate::side::Side>,
    optics: Option<crate::optics::Optics>,
    optical: Option<crate::optical::Optical>,
    recorder: Option<Recorder>,
    finished: Option<Finished>,
    fault: Fault,
    artifacts: Option<crate::artifacts::Artifacts>,
    last_data: Option<f64>,
    /// Session time of the next feedback second.
    fb_next: f64,
    /// Next whole second of the contact-quality hint.
    hint_next: f64,
    /// The recording was started by `feedback.start` (stops with it).
    auto_recording: bool,
    streamer: crate::streaming::Streamer,
    /// Session time of the next AI window.
    ai_next: f64,
    anchors: nf_feedback::anchors::Anchors,
    /// Eyes-closed scores seen after V_clear: capture V_sleep at play.
    ai_sleep_pending: bool,
}

/// Longest accepted session notes.
pub const MAX_NOTES: usize = 4000;

pub struct Session {
    state: AppState,
    sim: SimProvider,
    providers: Vec<Box<dyn DeviceProvider>>,
    source: Option<Box<dyn DeviceSource>>,
    sink: Option<Box<dyn crate::streaming::DatagramSink>>,
    outlets: Option<Box<dyn nf_types::StreamOutlets>>,
    ai: Option<Box<dyn nf_types::AiRuntime>>,
    /// Models auto-loaded once (cleared on install / remove).
    ai_autoloaded: Vec<nf_types::AiModel>,
    /// (device id, separate groups) the LSL outlets are open for.
    lsl_open: Option<(String, bool)>,
    live: Live,
    store: Box<dyn nf_store::Store>,
    events: Vec<Event>,
    /// Last absolute time passed to `tick` (tick works on deltas).
    last_tick: Option<f64>,
    /// Last settings doc written (or loaded).
    settings_doc: String,
    /// Background jobs (`job.start`).
    jobs: jobs_glue::Jobs,
    /// Runs job work on worker threads (native shells); none = stepped on tick.
    job_runner: Option<Box<dyn crate::jobs::JobRunner>>,
    /// Inside `batch` (jobs do not step, so a rollback cannot race one).
    batching: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

impl Session {
    /// A session with the simulators registered and nothing connected.
    pub fn new() -> Self {
        Self {
            state: AppState::default(),
            sim: SimProvider::default(),
            providers: Vec::new(),
            source: None,
            sink: None,
            outlets: None,
            ai: None,
            ai_autoloaded: Vec::new(),
            lsl_open: None,
            live: Live::default(),
            store: Box::new(nf_store::MemoryStore::default()),
            events: Vec::new(),
            last_tick: None,
            settings_doc: String::new(),
            jobs: jobs_glue::Jobs::default(),
            job_runner: None,
            batching: false,
        }
    }

    /// Use `store` for history (default: in memory).
    pub fn with_store(mut self, store: Box<dyn nf_store::Store>) -> Self {
        self.store = store;
        self.refresh_history();
        self.load_protocols();
        self.load_settings();
        self.state.recovery = crate::recovery::load(self.store.as_ref());
        self
    }

    /// Swap the history store (Settings → Storage → Move) without touching
    /// the live device. A recording in progress keeps checkpointing to the new one.
    pub fn replace_store(&mut self, store: Box<dyn nf_store::Store>) {
        self.store = store;
        self.refresh_history();
    }

    /// Copy the store to `path` (file backends only).
    pub fn copy_store_to(&self, path: &std::path::Path) -> Result<(), CoreError> {
        self.store.copy_to(path).map_err(|e| CoreError::BadRequest(e.0))
    }

    /// Checkpoint the running recording right away (app going to the
    /// background on mobile, where the OS may kill it without warning).
    pub fn checkpoint_now(&mut self) {
        self.live.next_checkpoint = f64::NEG_INFINITY;
        self.checkpoint();
    }

    /// Every [`crate::recovery::CHECKPOINT_S`] of recording: append the new
    /// body bytes and refresh the recovery doc.
    fn checkpoint(&mut self) {
        let now = self.state.time;
        if now < self.live.next_checkpoint || self.state.recovery.is_some() {
            return;
        }
        self.live.next_checkpoint = now + crate::recovery::CHECKPOINT_S;
        let trained = self.state.feedback.phase.active();
        let context = self.context(trained);
        let protocol = trained.then(|| self.state.feedback.protocol.id.clone());
        let Some(r) = self.live.recorder.as_mut() else { return };
        let (bytes, fb) = r.checkpoint();
        let p = crate::recovery::Pending {
            device_name: r.device.name.clone(),
            device_id: r.device.id.clone(),
            device_json: serde_json::to_string(&r.device).unwrap_or_default(),
            started_unix_ms: r.info.wall_clock_unix_ms,
            duration_s: r.info.duration,
            eeg_samples: r.info.eeg_samples,
            ppg_samples: r.info.ppg_samples,
            feedback_seconds: r.info.feedback_seconds,
            protocol,
            context: Some(context),
            annotations: r.annotations(),
        };
        let st = self.store.as_mut();
        let res = st
            .append_blob(crate::recovery::BODY, &bytes)
            .and_then(|()| st.clear_blob(crate::recovery::FEEDBACK))
            .and_then(|()| st.append_blob(crate::recovery::FEEDBACK, &fb))
            .and_then(|()| st.put_doc(crate::recovery::DOC, serde_json::to_string(&p).ok().as_deref()));
        if let Err(e) = res {
            self.emit(Event::StoreError { message: e.to_string() });
        }
    }

    fn recover(&mut self, keep: bool) -> Result<(), CoreError> {
        let p = self.state.recovery.take().ok_or_else(|| CoreError::BadRequest("nothing to recover".into()))?;
        if keep {
            let s = crate::recovery::restore(self.store.as_ref(), &p).map_err(CoreError::BadRequest)?;
            let id = self.store.insert(s).map_err(|e| CoreError::BadRequest(e.0))?;
            self.emit(Event::SessionSaved { id });
            self.refresh_history();
        }
        crate::recovery::clear(self.store.as_mut());
        Ok(())
    }

    fn load_settings(&mut self) {
        match self.store.get_doc(crate::settings::DOC_KEY) {
            Ok(Some(doc)) => match serde_json::from_str::<crate::settings::Persisted>(&doc) {
                Ok(p) => {
                    p.restore(&mut self.state);
                    self.settings_doc = doc;
                }
                Err(e) => self.emit(Event::StoreError { message: format!("settings ignored: {e}") }),
            },
            Ok(None) => {}
            Err(e) => self.emit(Event::StoreError { message: e.to_string() }),
        }
    }

    /// Write the settings doc if it changed since the last write.
    fn persist_settings(&mut self) {
        let doc = serde_json::to_string(&crate::settings::Persisted::of(&self.state)).unwrap_or_default();
        if doc == self.settings_doc {
            return;
        }
        match self.store.put_doc(crate::settings::DOC_KEY, Some(&doc)) {
            Ok(()) => self.settings_doc = doc,
            Err(e) => self.emit(Event::StoreError { message: format!("settings not saved: {e}") }),
        }
    }

    fn load_protocols(&mut self) {
        let (custom, errors) = crate::protocols::load(self.store.as_ref());
        self.state.custom_protocols = custom;
        for message in errors {
            self.emit(Event::StoreError { message });
        }
    }

    fn persist_protocols(&mut self) -> Result<(), CoreError> {
        crate::protocols::save(self.store.as_mut(), &self.state.custom_protocols).map_err(CoreError::BadRequest)
    }

    fn protocol_save(&mut self, draft: &crate::protocols::ProtocolDraft, replace: bool) -> Result<serde_json::Value, CoreError> {
        let problems = crate::protocols::validate(draft, &self.state.custom_protocols, replace);
        if let Some(p) = problems.first() {
            return Err(CoreError::InvalidArgs(format!("{}: {}", p.field, p.message)));
        }
        let p = crate::protocols::to_protocol(draft);
        let list = &mut self.state.custom_protocols;
        match list.iter_mut().find(|x| x.id == p.id) {
            Some(x) => *x = p.clone(),
            None => list.push(p.clone()),
        }
        if self.state.feedback.protocol.id == p.id {
            self.state.feedback.protocol = p.clone();
        }
        self.persist_protocols()?;
        Ok(json!(p))
    }

    fn protocol_delete(&mut self, id: &str, confirm: bool) -> Result<(), CoreError> {
        if !confirm {
            return Err(CoreError::InvalidArgs("deleting is permanent; pass confirm=true".into()));
        }
        let n = self.state.custom_protocols.len();
        self.state.custom_protocols.retain(|p| p.id != id);
        if self.state.custom_protocols.len() == n {
            return Err(CoreError::InvalidArgs(format!("no custom protocol `{id}`")));
        }
        if self.state.feedback.protocol.id == id {
            let d = crate::feedback::Trainer::default();
            self.state.feedback.minutes = d.minutes;
            self.state.feedback.protocol = d.protocol;
        }
        self.recent_forget(id);
        self.layers_forget(id);
        self.layers_load();
        self.persist_protocols()
    }

    fn refresh_history(&mut self) {
        self.state.history_location = self.store.location();
        match self.store.list() {
            Ok(l) => self.state.history = l,
            Err(e) => self.emit(Event::StoreError { message: e.to_string() }),
        }
    }

    /// Export a saved session (typed; `history.export` wraps it).
    pub fn history_export(&self, id: u64, format: crate::ExportFormat) -> Result<Vec<u8>, CoreError> {
        if format == crate::ExportFormat::Pdf {
            let trust = self.history_trust(id)?;
            return Ok(crate::report::pdf(&self.stored(id)?.meta, &trust));
        }
        let (f, start) = self.history_finished(id)?;
        export(&f, format, start).map_err(CoreError::BadRequest)
    }

    /// A saved session as a finished recording, with its EDF start.
    fn history_finished(&self, id: u64) -> Result<(Finished, crate::recording::EdfStart), CoreError> {
        let s = self.stored(id)?;
        let device: DeviceInfo = serde_json::from_str(&s.device_json).map_err(|e| CoreError::BadRequest(format!("stored device: {e}")))?;
        let info = crate::recording::RecordingInfo {
            active: false,
            device: device.id.clone(),
            started: 0.0,
            duration: s.meta.duration_s,
            eeg_samples: s.meta.eeg_samples,
            ppg_samples: s.meta.ppg_samples,
            optics_samples: 0,
            feedback_seconds: s.meta.feedback_seconds,
            bytes: s.body.len(),
            wall_clock_unix_ms: s.meta.started_unix_ms,
            saved_id: Some(id),
        };
        let f = Finished { device, info, body: s.body, annotations: s.meta.annotations };
        let start = f.info.wall_clock_unix_ms.map_or((1985, 1, 1, 0, 0, 0), crate::recording::civil_utc);
        Ok((f, start))
    }

    fn import_prepare(&self, req: &crate::import::ImportRequest) -> Result<crate::import::Prepared, CoreError> {
        let bytes = crate::import::base64_decode(&req.data_base64)?;
        self.import_bytes(&bytes, &req.file_name, req.utc_offset_minutes.unwrap_or(0))
    }

    /// Parse (and band) an import without saving (typed; the UI uses it so
    /// the dialog does not round-trip megabytes through base64).
    pub fn import_bytes(&self, bytes: &[u8], file_name: &str, utc_offset_minutes: i32) -> Result<crate::import::Prepared, CoreError> {
        crate::import::prepare(bytes, file_name, utc_offset_minutes, self.state.mains_mode)
    }

    fn history_import(&mut self, req: &crate::import::ImportRequest) -> Result<Reply, CoreError> {
        let p = self.import_prepare(req)?;
        let summary = p.preview().summary;
        let id = self.import_save(p.into_stored())?;
        Ok(json!({ "id": id, "summary": summary }))
    }

    /// Store a prepared import; emits `SessionSaved`.
    pub fn import_save(&mut self, s: nf_store::StoredSession) -> Result<u64, CoreError> {
        let id = self.store.insert(s).map_err(|e| CoreError::BadRequest(e.to_string()))?;
        self.emit(Event::SessionSaved { id });
        self.refresh_history();
        Ok(id)
    }

    fn stored(&self, id: u64) -> Result<nf_store::StoredSession, CoreError> {
        self.store
            .get(id)
            .map_err(|e| CoreError::BadRequest(e.to_string()))?
            .ok_or_else(|| CoreError::InvalidArgs(format!("no session {id}")))
    }

    fn set_notes(&mut self, id: u64, notes: &str) -> Result<(), CoreError> {
        if notes.chars().count() > MAX_NOTES {
            return Err(CoreError::InvalidArgs(format!("notes are limited to {MAX_NOTES} characters")));
        }
        if !self.store.set_notes(id, notes).map_err(|e| CoreError::BadRequest(e.to_string()))? {
            return Err(CoreError::InvalidArgs(format!("no session {id}")));
        }
        self.refresh_history();
        Ok(())
    }

    /// What was in effect while recording (kept with the session).
    fn context(&self, trained: bool) -> serde_json::Value {
        let s = &self.state;
        json!({
            "app_version": crate::APP_VERSION,
            "protocol": trained.then_some(&s.feedback.protocol),
            "minutes": s.feedback.minutes,
            "percentile": s.feedback.percentile,
            "guard": s.feedback.guard,
            "mains": s.mains_mode,
            "audio": s.audio,
            "settings": s.settings,
            "marks": if trained && s.settings.markers_in_feedback { s.feedback.marks.clone() } else { Vec::new() },
        })
    }

    /// Persist a finished recording (with its feedback summary).
    fn save(&mut self, f: &Finished) {
        let fb = &self.state.feedback;
        let trained = f.info.feedback_seconds > 0;
        let meta = nf_store::SessionMeta {
            id: 0,
            started_unix_ms: f.info.wall_clock_unix_ms,
            duration_s: f.info.duration,
            device_id: f.device.id.clone(),
            device_name: f.device.name.clone(),
            protocol: trained.then(|| fb.protocol.id.to_owned()),
            summary: if trained { fb.summary.as_ref().and_then(|s| serde_json::to_value(s).ok()) } else { None },
            eeg_samples: f.info.eeg_samples,
            ppg_samples: f.info.ppg_samples,
            feedback_seconds: f.info.feedback_seconds,
            bytes: f.body.len() as u64,
            import: None,
            notes: String::new(),
            context: Some(self.context(trained)),
            annotations: f.annotations.clone(),
        };
        let s = nf_store::StoredSession { meta, device_json: serde_json::to_string(&f.device).unwrap_or_default(), body: f.body.clone() };
        match self.store.insert(s) {
            Ok(id) => {
                if trained {
                    self.state.feedback.saved_id = Some(id);
                } else if let Some(r) = self.state.recording.as_mut() {
                    r.saved_id = Some(id);
                }
                self.emit(Event::SessionSaved { id });
            }
            Err(e) => self.emit(Event::StoreError { message: e.to_string() }),
        }
        self.refresh_history();
    }

    /// App exit (`.ai/contracts/device-autoconnect.md` rule 8): end the
    /// recording, drop the device (its transport halts and disconnects), stop
    /// scans and wait for every provider to finish, `timeout_s` in total
    /// ([`SHUTDOWN_TIMEOUT_S`] in the shells). Not a user Disconnect: the
    /// remembered device stays the auto-reconnect target. Returns what was
    /// still open when the time ran out.
    pub fn shutdown(&mut self, timeout_s: f64) -> Vec<String> {
        self.disconnect();
        self.state.auto.stop();
        self.persist_settings();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(timeout_s.max(0.0));
        let mut errors = Vec::new();
        for p in &mut self.providers {
            let left = deadline.saturating_duration_since(std::time::Instant::now()).as_secs_f64();
            if let Err(e) = p.shutdown(left) {
                errors.push(format!("{}: {e}", p.scheme()));
            }
        }
        errors
    }

    /// Add a real device provider (desktop BLE, Android JNI transport, ...).
    pub fn register_provider(&mut self, provider: Box<dyn DeviceProvider>) {
        if provider.can_scan() {
            self.state.scanners.push(provider.scheme().to_owned());
        }
        self.providers.push(provider);
    }

    /// Simulators plus everything the providers currently see.
    pub fn device_list(&self) -> Vec<DeviceInfo> {
        // Simulators only in debug mode (on by default).
        let mut all = if self.state.settings.debug { self.sim.list() } else { Vec::new() };
        for p in &self.providers {
            all.extend(p.list());
        }
        all
    }

    /// Schemes of providers with a scan running.
    pub fn scanning(&self) -> Vec<&'static str> {
        self.providers.iter().filter(|p| p.scanning()).map(|p| p.scheme()).collect()
    }

    /// `scheme: error` of providers that reported one.
    pub fn provider_errors(&self) -> Vec<String> {
        self.providers.iter().filter_map(|p| p.last_error().map(|e| format!("{}: {e}", p.scheme()))).collect()
    }

    /// The history / document store (read-only).
    pub fn store(&self) -> &dyn nf_store::Store {
        self.store.as_ref()
    }

    pub fn state(&self) -> &AppState {
        &self.state
    }

    /// The command/query catalog.
    pub fn commands() -> &'static [CommandSpec] {
        SPECS
    }

    /// `Ok` if the command can run now, else the disabled reason.
    pub fn enabled(&self, id: &str) -> Result<(), String> {
        let spec = find(id).ok_or_else(|| format!("unknown command `{id}`"))?;
        (spec.enabled)(&self.state)
    }

    /// Run several commands atomically. All steps are parsed first (an
    /// unknown id or bad params fails before anything runs); if any step
    /// fails, state is rolled back to before the batch.
    pub fn batch(&mut self, steps: &[(String, serde_json::Value)]) -> Result<Reply, CoreError> {
        let parsed = steps
            .iter()
            .enumerate()
            .map(|(i, (id, p))| Request::parse(id, p.clone()).map_err(|e| CoreError::BadRequest(format!("step {i}: {e}"))))
            .collect::<Result<Vec<_>, _>>()?;
        let irreversible = |r: &Request| {
            matches!(
                r,
                Request::Command(
                    Command::HistoryDelete { .. } | Command::HistoryImport(_) | Command::RecoveryRestore | Command::RecoveryDiscard
                )
            )
        };
        if let Some(i) = parsed.iter().position(irreversible) {
            return Err(CoreError::BadRequest(format!(
                "step {i}: history.delete / history.import / recovery.restore / recovery.discard change saved data and cannot be rolled back; run them on their own, outside a batch"
            )));
        }
        if let Some(i) = parsed.iter().position(|r| matches!(r, Request::Command(Command::AiInstall { .. } | Command::AiRemove { .. }))) {
            return Err(CoreError::BadRequest(format!(
                "step {i}: ai.install / ai.remove write or delete model files (a download runs in the background) and cannot be rolled back; run them on their own, outside a batch"
            )));
        }
        if let Some(i) = parsed.iter().position(|r| matches!(r, Request::Command(Command::JobStart { .. } | Command::JobCancel { .. }))) {
            return Err(CoreError::BadRequest(format!(
                "step {i}: job.start / job.cancel start or stop background work and cannot be rolled back; run them on their own, outside a batch"
            )));
        }
        let loaded = self.state.ai.loaded();
        let checkpoint = (self.state.clone(), self.sim.config, self.events.len(), self.live.clone());
        let mut results = Vec::with_capacity(parsed.len());
        self.batching = true;
        let r = self.batch_steps(parsed, steps.len(), &mut results);
        self.batching = false;
        if let Err(e) = r {
            self.rollback(checkpoint);
            self.ai_restore_loaded(loaded);
            return Err(e);
        }
        Ok(json!({ "results": results, "revision": self.state.revision }))
    }

    fn batch_steps(&mut self, parsed: Vec<Request>, n: usize, results: &mut Vec<Reply>) -> Result<(), CoreError> {
        for (i, req) in parsed.into_iter().enumerate() {
            match self.run(req) {
                Ok(v) => results.push(v),
                Err(e) => {
                    return Err(CoreError::BadRequest(format!("step {i} failed: {e}; applied {i}, not run {}, rolled back", n - i - 1)));
                }
            }
        }
        Ok(())
    }

    fn rollback(&mut self, (state, sim, events, live): (AppState, nf_sim::SimConfig, usize, Live)) {
        self.live = live;
        let reopen = state.device.as_ref().map(|d| d.id.clone());
        let changed = self.state.device.as_ref().map(|d| &d.id) != state.device.as_ref().map(|d| &d.id) || self.state.time != state.time;
        self.sim.config = sim;
        self.events.truncate(events);
        if changed {
            // Sources are not cloneable: reopen the previous device fresh.
            self.source = match &reopen {
                Some(id) => self.open(id).ok(),
                None => None,
            };
        }
        let protocols_changed = self.state.custom_protocols != state.custom_protocols;
        self.restore_notes(&state.history);
        self.state = state;
        if protocols_changed && self.persist_protocols().is_err() {
            self.emit(Event::StoreError { message: "custom protocols could not be restored after a rolled-back batch".into() });
        }
        self.persist_settings();
        // Sessions saved inside the batch (a stopped recording) stay saved.
        self.refresh_history();
    }

    /// Undo note edits of a rolled-back batch.
    fn restore_notes(&mut self, before: &[nf_store::SessionMeta]) {
        for m in before {
            let now = self.state.history.iter().find(|h| h.id == m.id);
            if now.is_some_and(|h| h.notes != m.notes) && self.store.set_notes(m.id, &m.notes).is_err() {
                self.emit(Event::StoreError { message: format!("notes of session {} could not be restored", m.id) });
            }
        }
    }

    pub fn drain_events(&mut self) -> Vec<crate::Event> {
        std::mem::take(&mut self.events)
    }

    /// Feed wall-clock time (seconds, any origin). Advances session time by
    /// the delta since the previous call. Call once per UI frame.
    pub fn tick(&mut self, now: f64) {
        if self.store.take_changed() {
            self.refresh_history();
        }
        let dt = match self.last_tick {
            Some(last) if now > last => now - last,
            _ => 0.0,
        };
        self.last_tick = Some(now);
        self.advance(dt.min(1.0)); // cap a stalled frame / suspended tab
    }

    fn advance(&mut self, dt: f64) {
        if !(dt.is_finite() && dt > 0.0) {
            return;
        }
        self.state.time += dt;
        let now = self.state.time;
        self.sync_lsl();
        if let Some((mut packets, optical, accel, athena)) = self.poll_device(now) {
            self.route_aux(&mut packets, &accel);
            self.route_side_streams(&packets, &optical, &accel, &athena);
            let full = self.process_eeg(&mut packets);
            self.flush_stream();
            self.track_outage(now);
            if let Some(r) = self.live.recorder.as_mut() {
                r.tick(now);
                self.state.recording = Some(r.info.clone());
            }
            if full {
                self.stop_recording("size limit reached");
            } else if self.live.recorder.is_some() {
                self.checkpoint();
            }
        }
        self.auto_reconnect(now);
        self.ai_tick();
        self.feedback_tick(now);
        self.hint_tick(now);
        self.jobs_tick();
    }

    /// The recording's `disconnect` spans follow the same rule as the
    /// feedback pause: the link is down, or no data for [`STALE_S`]. The
    /// span starts at the last data.
    fn track_outage(&mut self, now: f64) {
        let Some(r) = self.live.recorder.as_mut() else { return };
        let streaming = matches!(self.state.link, Some(LinkState::Streaming));
        let up = streaming && self.live.last_data.is_some_and(|t| now - t <= STALE_S);
        r.link(self.live.last_data.unwrap_or(now).min(now), now, up);
    }

    /// Contact-quality hint, once per second (suggests; never excludes).
    fn hint_tick(&mut self, now: f64) {
        if now + 1e-9 < self.live.hint_next {
            return;
        }
        self.live.hint_next = now.floor() + 1.0;
        let (Some(dev), Some(sig)) = (&self.state.device, &self.live.signal) else { return };
        let live = !crate::replay::is_replay(&dev.id) && matches!(self.state.link, Some(LinkState::Streaming));
        let fresh = live && self.live.last_data.is_some_and(|t| now - t <= STALE_S);
        let movement = self.live.artifacts.as_ref().and_then(crate::artifacts::Artifacts::movement_score);
        let before = self.state.analysis.hint.active.clone();
        let input = crate::analysis::HintInput { t: now, channels: &dev.channels, quality: fresh.then_some(&sig.quality[..]), movement };
        let mut h = std::mem::take(&mut self.state.analysis.hint);
        h.step(&self.state.analysis, &input);
        self.state.analysis.hint = h;
        if self.state.analysis.hint.active != before {
            self.state.revision += 1;
        }
    }

    /// Keep the latest device-reported pad quality (Crown), averaged over
    /// the frames of this poll; a simulated bad pad reports poor quality too.
    fn crown_quality(&mut self, frames: Vec<Vec<f32>>) {
        let n = frames.len();
        let Some(len) = frames.first().map(Vec::len) else { return };
        let mut sum = vec![0.0; len];
        for f in &frames {
            sum.iter_mut().zip(f).for_each(|(s, q)| *s += f64::from(*q) / n as f64);
        }
        for &b in &self.live.fault.bad {
            if let Some(q) = sum.get_mut(b) {
                *q = 0.1;
            }
        }
        self.live.crown_q = Some((sum, self.state.time));
    }

    fn mark_oob(&mut self, ch: usize) {
        let now = self.state.time;
        if self.live.oob.len() <= ch {
            self.live.oob.resize(ch + 1, f64::NEG_INFINITY);
        }
        self.live.oob[ch] = now;
    }

    /// Drop faults whose duration (or auto-reconnect) has passed.
    fn expire_faults(&mut self, now: f64) {
        let before = self.state.faults.len();
        self.state.faults.retain(|f| f.end().is_none_or(|e| now < e));
        if self.state.faults.len() != before {
            self.state.revision += 1;
        }
    }

    /// Quality overrides after each snapshot: a pad that delivered NaN /
    /// inf / beyond-ADC samples in the last window scores 0; then Crown.
    fn apply_quality_overrides(&mut self) {
        let now = self.state.time;
        if let Some(sig) = self.live.signal.as_mut() {
            for (q, t) in sig.quality.iter_mut().zip(&self.live.oob) {
                if now - t < OOB_HOLD_S {
                    *q = 0.0;
                }
            }
        }
        self.apply_crown_quality();
    }

    fn add_fault(&mut self, kind: crate::faults::FaultKind, duration_s: Option<f64>, channels: Vec<String>) -> Result<Reply, CoreError> {
        let bad = |m: &str| CoreError::InvalidArgs(m.into());
        if duration_s.is_some_and(|d| !(d.is_finite() && d > 0.0 && d <= MAX_ADVANCE_S)) {
            return Err(bad("duration_s must be in (0, 3600]"));
        }
        match kind {
            crate::faults::FaultKind::Noise { clean_fraction } if !(0.0..=1.0).contains(&clean_fraction) => {
                return Err(bad("clean_fraction must be in [0, 1]"))
            }
            crate::faults::FaultKind::Disconnect { reconnect_after_s: Some(r) } if !(r.is_finite() && r > 0.0) => {
                return Err(bad("reconnect_after_s must be > 0"))
            }
            _ => {}
        }
        if self.state.faults.len() >= crate::faults::MAX_FAULTS {
            return Err(bad("too many faults; clear some first"));
        }
        let chans = self.state.device.as_ref().map(|d| d.channels.clone()).unwrap_or_default();
        let idx = channels
            .iter()
            .map(|n| chans.iter().position(|c| c == n).ok_or_else(|| CoreError::InvalidArgs(format!("unknown channel `{n}`"))))
            .collect::<Result<Vec<_>, _>>()?;
        self.live.next_fault += 1;
        let now = self.state.time;
        let f =
            crate::faults::ActiveFault { id: self.live.next_fault, kind, channels, started: now, until: duration_s.map(|d| now + d), idx };
        let reply = json!({ "id": f.id, "ends": f.end() });
        self.state.faults.push(f);
        Ok(reply)
    }

    /// Settings → Devices "Crown signal quality": replace the app score with
    /// the Crown's own of the last [`CROWN_Q_MAX_AGE_S`]; without a fresh
    /// one the app score stays. Legacy `resolve_pad_quality`.
    fn apply_crown_quality(&mut self) {
        let crown = self.state.device.as_ref().is_some_and(|d| d.kind == nf_types::DeviceKind::Crown);
        if !crown || self.state.settings.crown_quality != crate::settings::QualitySource::Crown {
            return;
        }
        let Some((q, t)) = &self.live.crown_q else { return };
        if self.state.time - t > CROWN_Q_MAX_AGE_S {
            return;
        }
        if let Some(sig) = self.live.signal.as_mut() {
            for (dst, src) in sig.quality.iter_mut().zip(q) {
                *dst = crate::signal::crown_quality_to_score(*src) as f32;
            }
        }
    }

    /// Drain the device (always, so resume has no backlog burst; pause only
    /// freezes the views), track the link and apply simulated faults.
    fn poll_device(&mut self, now: f64) -> Option<Polled> {
        let fresh = self.source.as_ref()?.info();
        if self.state.device.as_ref() != Some(&fresh) {
            self.apply_device_info(fresh);
        }
        let src = self.source.as_mut()?;
        let mut packets = src.poll(now);
        let mut optical = src.poll_ppg(now);
        let mut accel = src.poll_accel(now);
        let athena = src.poll_optics(now);
        let quality = src.poll_quality(now);
        let mut link = src.link();
        let battery = src.battery();
        self.crown_quality(quality);
        if battery.is_some() && self.state.battery != battery {
            self.state.battery = battery;
        }
        self.expire_faults(now);
        if let Some(dev) = &self.state.device {
            if crate::faults::inject(&self.state.faults, dev, &mut packets, &mut optical, &mut accel) {
                link = nf_types::LinkState::Lost { reason: "simulated disconnect".into() };
                if let Some(sig) = self.live.signal.as_mut().filter(|_| !self.state.paused) {
                    sig.pad_to(now);
                }
            }
        }
        if self.state.link.as_ref() != Some(&link) {
            self.state.link = Some(link.clone());
            self.state.revision += 1;
            self.emit(Event::LinkChanged { link });
        }
        if self.live.fault.dropout {
            packets.clear();
            optical.clear();
            accel.clear();
        }
        if let Some(dev) = &self.state.device {
            inject_artifacts(&self.live.fault, dev, &mut packets, &mut accel);
        }
        if !packets.is_empty() {
            self.live.last_data = Some(now);
        }
        for p in packets.iter_mut().filter(|p| self.live.fault.bad.contains(&usize::from(p.electrode))) {
            let n = p.samples.len();
            for (k, x) in p.samples.iter_mut().enumerate() {
                let t = p.time - (n - 1 - k) as f64 / 256.0;
                *x += (FAULT_UV * (std::f64::consts::TAU * 3.0 * t).sin()) as f32;
            }
        }
        Some((packets, optical, accel, athena))
    }

    /// Take AUX packets out of the EEG path: shown when Settings → Devices
    /// "Muse AUX channels" is on, recorded when "Record AUX channels" is too.
    /// Also feeds the Movement pane's accelerometer buffer.
    fn route_aux(&mut self, packets: &mut Vec<EegPacket>, accel: &[AccelPacket]) {
        let Some(side) = self.live.side.as_mut() else { return };
        let (show, rec) = (self.state.settings.muse_aux, self.state.settings.muse_aux && self.state.settings.record_aux);
        let paused = self.state.paused;
        let recorder = &mut self.live.recorder;
        packets.retain(|p| {
            let Some(k) = side.aux_index(p) else { return usize::from(p.electrode) < side.aux_index_base() };
            if show && !paused {
                side.push_aux(k, &p.samples);
            }
            if let (true, Some(r)) = (rec, recorder.as_mut()) {
                r.aux(p);
            }
            false
        });
        if !paused {
            accel.iter().for_each(|p| side.push_accel(p));
        }
    }

    /// Artifact detector, recorder (recording continues while paused), optics.
    fn route_side_streams(&mut self, packets: &[EegPacket], optical: &[PpgPacket], accel: &[AccelPacket], athena: &[OpticsPacket]) {
        if let Some(a) = self.live.artifacts.as_mut() {
            accel.iter().for_each(|p| a.accel(p));
            if let Some(d) = &self.state.device {
                a.excluded = d.channels.iter().map(|n| self.state.analysis.is_excluded(n)).collect();
            }
            packets.iter().for_each(|p| a.eeg(p));
        }
        if let Some(r) = self.live.recorder.as_mut() {
            optical.iter().for_each(|p| r.ppg(p));
            athena.iter().for_each(|p| r.optics(p));
            accel.iter().for_each(|p| r.accel(p));
        }
        if self.streaming() {
            optical.iter().for_each(|p| self.live.streamer.ppg(p));
            accel.iter().for_each(|p| self.live.streamer.accel(p));
        }
        if let Some(o) = self.live.optical.as_mut() {
            if !self.state.paused {
                athena.iter().for_each(|p| o.push(p));
            }
        }
        // Optics always ingest (the recording's HR/SpO2 means must not miss
        // a paused stretch); Pause only freezes what the HR view presents.
        if let Some(o) = self.live.optics.as_mut() {
            optical.iter().for_each(|p| o.push(p));
            if !self.state.paused {
                o.view_time = o.time;
            }
        }
    }

    /// Record and condition EEG into band snapshots. Returns true when the
    /// recorder hit its size limit.
    fn process_eeg(&mut self, packets: &mut [EegPacket]) -> bool {
        let mut full = false;
        for p in packets.iter_mut() {
            let bad = crate::faults::sanitize(p);
            if bad {
                self.mark_oob(usize::from(p.electrode));
            }
            if let Some(r) = self.live.recorder.as_mut() {
                full |= !r.eeg(p);
            }
            if self.state.paused {
                continue;
            }
            let Some(sig) = self.live.signal.as_mut() else { continue };
            let before = sig.applied();
            let snap = sig.push_flagged(p, bad);
            if self.state.streaming.settings.enabled {
                let ch = usize::from(p.electrode);
                self.live.streamer.eeg(ch, p.time, &sig.last(ch, p.samples.len(), true));
            }
            let (after, detected) = (sig.applied(), sig.detected());
            if after != before {
                self.emit(Event::MainsChanged { applied: mains_name(after).into(), detected: mains_name(detected).into() });
            }
            let Some(snap) = snap else { continue };
            self.apply_quality_overrides();
            if self.state.streaming.settings.enabled {
                self.live.streamer.bands(&snap);
            }
            if let Some(r) = self.live.recorder.as_mut() {
                r.bands(&snap);
            }
            if let Some(a) = self.live.artifacts.as_mut() {
                a.gamma(&snap.powers);
            }
            self.state.bands.push(snap);
        }
        full
    }

    /// Streaming is on and a device is connected (syncs the streamer).
    fn streaming(&mut self) -> bool {
        let s = &self.state.streaming.settings;
        let transport = match s.protocol {
            crate::streaming::StreamProtocol::Osc => self.sink.is_some(),
            crate::streaming::StreamProtocol::Lsl => self.outlets.is_some(),
        };
        match (&self.state.device, s.enabled && transport) {
            (Some(d), true) => {
                self.live.streamer.sync(d, s);
                true
            }
            _ => false,
        }
    }

    /// Open, reopen or close the LSL outlets to match settings and device.
    fn sync_lsl(&mut self) {
        let st = &mut self.state.streaming;
        let Some(outlets) = self.outlets.as_mut() else { return };
        let s = &st.settings;
        let want = match &self.state.device {
            Some(d) if s.enabled && s.protocol == crate::streaming::StreamProtocol::Lsl => Some((d.id.clone(), s.separate_groups)),
            _ => None,
        };
        if want != self.lsl_open {
            outlets.close();
            if want.is_some() {
                let specs = crate::streaming::outlet_specs(self.state.device.as_ref(), s.separate_groups);
                if let Err(e) = outlets.open(&specs) {
                    st.stats.last_error = Some(e);
                }
            }
            self.lsl_open = want;
        }
        st.stats.lsl_consumers = if self.lsl_open.is_some() { outlets.consumers() } else { 0 };
    }

    /// Push complete chunks to the LSL outlets.
    fn flush_lsl(&mut self) {
        let (rows, dropped) = self.live.streamer.take_rows();
        let st = &mut self.state.streaming;
        st.stats.dropped_samples += dropped;
        let Some(o) = self.outlets.as_mut().filter(|_| self.lsl_open.is_some()) else { return };
        for (i, v) in rows {
            match o.push(i, &v) {
                Ok(()) => {
                    st.stats.packets_sent += 1;
                    st.stats.bytes_sent += 4 * v.len() as u64;
                }
                Err(e) => st.stats.last_error = Some(e),
            }
        }
    }

    /// Hand encoded OSC datagrams to the shell's sink (or rows to LSL).
    fn flush_stream(&mut self) {
        if self.state.streaming.settings.protocol == crate::streaming::StreamProtocol::Lsl {
            self.sync_lsl();
            return self.flush_lsl();
        }
        let (out, dropped) = self.live.streamer.take();
        let st = &mut self.state.streaming;
        st.stats.dropped_samples += dropped;
        let Some(sink) = self.sink.as_mut().filter(|_| st.settings.enabled) else { return };
        for d in out {
            match sink.send(&st.settings.ip, st.settings.port, &d) {
                Ok(()) => {
                    st.stats.packets_sent += 1;
                    st.stats.bytes_sent += d.len() as u64;
                }
                Err(e) => st.stats.last_error = Some(e),
            }
        }
    }

    /// Trust trace of a saved session.
    /// History thumbnail: up to `n` points 0..=1 — the per-second feedback
    /// value (normalised by its max) or, for plain recordings, relative alpha.
    pub fn history_thumb(&self, id: u64, n: usize) -> Result<Vec<f32>, CoreError> {
        let s = self.stored(id)?;
        let records = nf_format::parse_body(&s.body).map_err(|e| CoreError::BadRequest(e.0))?;
        let mut v: Vec<f32> = records
            .iter()
            .filter_map(|r| if let nf_format::Record::Feedback { value, .. } = r { Some(*value).filter(|x| x.is_finite()) } else { None })
            .collect();
        if v.is_empty() {
            v = records
                .iter()
                .filter_map(|r| match r {
                    nf_format::Record::Bands { electrode: 0, bands, .. } => {
                        let t: f32 = bands.iter().sum();
                        (t > 0.0).then(|| bands[2] / t)
                    }
                    _ => None,
                })
                .collect();
        }
        Ok(crate::trust::downsample(&v, n))
    }

    pub fn history_trust(&self, id: u64) -> Result<crate::trust::Trust, CoreError> {
        let s = self.stored(id)?;
        let records = nf_format::parse_body(&s.body).map_err(|e| CoreError::BadRequest(e.0))?;
        let mut marks = crate::trust::marks(s.meta.import.as_ref());
        marks.extend(crate::trust::live_marks(s.meta.context.as_ref()));
        Ok(crate::trust::build(crate::trust::rows_from_records(&records), marks))
    }

    /// Register the LSL outlet transport (desktop shells).
    pub fn set_stream_outlets(&mut self, outlets: Box<dyn nf_types::StreamOutlets>) {
        self.outlets = Some(outlets);
        self.state.streaming.lsl_transport = true;
    }

    /// Register the network transport for streaming out (desktop shells).
    pub fn set_stream_sink(&mut self, sink: Box<dyn crate::streaming::DatagramSink>) {
        self.sink = Some(sink);
        self.state.streaming.transport = true;
    }

    /// Sleep Guard: the eyes-closed seconds only count once the awake
    /// reference (V_clear) exists; say so instead of silently stalling.
    fn flag_missing_clear(&mut self) {
        let f = &mut self.state.feedback;
        let staged_closed = f.protocol.guard_only && f.calibration.as_ref().is_some_and(|c| c.stage == nf_feedback::CalStage::EyesClosed);
        if staged_closed && !self.live.anchors.has_clear() {
            if let Some(c) = f.calibration.as_mut() {
                c.awake_missing = true;
                c.waiting.get_or_insert_with(|| crate::feedback::AWAKE_MISSING.into());
            }
        }
    }

    /// Run the feedback state machine for every whole second up to `now`.
    fn feedback_tick(&mut self, now: f64) {
        while self.state.feedback.phase.active() && now + 1e-9 >= self.live.fb_next {
            let t = self.live.fb_next;
            self.live.fb_next += 1.0;
            let mut obs = self.observation(t);
            obs.ai = self.state.ai.value_at(self.state.time);
            // Legacy parity: no AI baseline sample before V_clear exists.
            if self.state.feedback.phase == crate::feedback::Phase::Calibrating && !self.live.anchors.has_clear() {
                obs.ai = None;
            }
            if let Some(a) = self.live.artifacts.as_mut() {
                a.eye_markers = self.state.settings.eye_markers;
                obs.artifact = a.second(t);
                self.state.feedback.marks.append(&mut a.marks);
                if let (Some(r), Some(s)) = (self.live.recorder.as_mut(), a.status.movement_score) {
                    r.movement(t, s);
                }
            }
            let mut out = Vec::new();
            let n = self.state.feedback.results.len();
            self.state.feedback.second(t, &obs, &mut out);
            self.flag_missing_clear();
            if let Some(r) = self.live.recorder.as_mut() {
                self.state.feedback.results[n..].iter().for_each(|x| r.feedback(x));
            }
            self.changes(out);
        }
    }

    fn changes(&mut self, out: Vec<Change>) {
        if self.live.auto_recording && out.contains(&Change::Phase(Phase::Ended)) {
            self.stop_recording("feedback ended");
        }
        for c in out {
            self.emit(match c {
                Change::Phase(phase) => Event::Feedback { phase },
                Change::Chime => Event::Chime,
                Change::GuardChime => Event::GuardChime,
                Change::ReconnectPrompt => Event::ReconnectPrompt,
            });
        }
    }

    fn observation(&self, now: f64) -> Observation {
        let (Some(dev), Some(sig)) = (&self.state.device, &self.live.signal) else { return Observation::default() };
        let fresh = self.live.last_data.is_some_and(|t| now - t <= STALE_S) && sig.bands_linear.len() == dev.channels.len();
        let idx: Vec<usize> = TARGET_PADS
            .iter()
            .find_map(|pair| pair.iter().map(|n| dev.channels.iter().position(|c| c == n)).collect::<Option<Vec<_>>>())
            .unwrap_or_else(|| (0..dev.channels.len()).collect());
        let an = &self.state.analysis;
        let excluded: Vec<String> = idx.iter().map(|&i| dev.channels[i].clone()).filter(|n| an.is_excluded(n)).collect();
        let idx: Vec<usize> = idx.into_iter().filter(|&i| !an.is_excluded(&dev.channels[i])).collect();
        Observation {
            excluded,
            connected: fresh,
            names: idx.iter().map(|&i| dev.channels[i].clone()).collect(),
            pads: idx.iter().map(|&i| sig.bands_linear.get(i).copied().unwrap_or_default()).collect(),
            quality: idx.iter().map(|&i| if fresh { f64::from(sig.quality.get(i).copied().unwrap_or(0.0)) } else { 0.0 }).collect(),
            artifact: None,
            ai: None,
        }
    }

    /// Apply a feedback transition; emits its events.
    fn feedback<T>(&mut self, f: impl FnOnce(&mut crate::feedback::Trainer, &mut Vec<Change>) -> T) -> T {
        let mut out = Vec::new();
        let r = f(&mut self.state.feedback, &mut out);
        self.changes(out);
        r
    }

    /// Typed access for views.
    pub fn trainer(&self) -> &crate::feedback::Trainer {
        &self.state.feedback
    }

    fn start_recording(&mut self, wall_clock_unix_ms: Option<f64>) -> Result<(), CoreError> {
        check_wall_clock(wall_clock_unix_ms)?;
        let dev = self.state.device.clone().ok_or_else(|| CoreError::Device("no device connected".into()))?;
        if crate::replay::is_replay(&dev.id) {
            return Err(CoreError::Device("a replay is not recorded again".into()));
        }
        if self.state.recovery.is_none() {
            crate::recovery::clear(self.store.as_mut());
        }
        self.live.next_checkpoint = self.state.time + crate::recovery::CHECKPOINT_S;
        let r = Recorder::start(dev, self.state.time, wall_clock_unix_ms);
        self.emit(Event::RecordingStarted { device: r.info.device.clone() });
        if let Some(o) = self.live.optics.as_mut() {
            o.begin_run(self.state.time);
        }
        self.state.recording = Some(r.info.clone());
        self.live.recorder = Some(r);
        if let Some(sig) = self.live.signal.as_mut() {
            sig.lock(true);
        }
        Ok(())
    }

    fn stop_recording(&mut self, reason: &str) {
        if let Some(r) = self.live.recorder.take() {
            if let Some(o) = self.live.optics.as_mut() {
                o.end_run();
            }
            if let Some(sig) = self.live.signal.as_mut() {
                if sig.lock(false) {
                    let (a, d) = (mains_name(sig.applied()).into(), mains_name(sig.detected()).into());
                    self.emit(Event::MainsChanged { applied: a, detected: d });
                }
            }
            let f = r.finish();
            self.emit(Event::RecordingStopped { duration: f.info.duration, eeg_samples: f.info.eeg_samples, reason: reason.into() });
            self.state.recording = Some(f.info.clone());
            self.live.auto_recording = false;
            self.save(&f);
            if self.state.recovery.is_none() {
                crate::recovery::clear(self.store.as_mut());
            }
            self.live.finished = Some(f);
        }
    }

    fn emit(&mut self, e: Event) {
        if self.events.len() >= MAX_EVENTS {
            self.events.remove(0);
        }
        self.events.push(e);
    }

    /// Parse and run a tool call by name.
    pub fn call(&mut self, id: &str, params: serde_json::Value) -> Result<Reply, CoreError> {
        let req = Request::parse(id, params)?;
        self.run(req)
    }

    pub fn run(&mut self, req: Request) -> Result<Reply, CoreError> {
        match req {
            Request::Command(c) => self.execute(c),
            Request::Query(q) => {
                let id = Request::Query(q.clone()).id();
                if let Err(reason) = self.enabled(&id) {
                    return Err(CoreError::Disabled { id, reason });
                }
                self.query(&q)
            }
        }
    }

    /// Run a command. Checks `enabled` first; a failing command leaves
    /// state unchanged. Bumps `revision` on success (except clock/events).
    pub fn execute(&mut self, cmd: Command) -> Result<Reply, CoreError> {
        let id = Request::Command(cmd.clone()).id();
        if let Err(reason) = self.enabled(&id) {
            return Err(CoreError::Disabled { id, reason });
        }
        let bumps = !matches!(cmd, Command::ClockAdvance { .. } | Command::EventsDrain);
        let reply = self.apply(cmd)?;
        if bumps {
            self.persist_settings();
            self.state.revision += 1;
        }
        Ok(reply)
    }

    // Flat dispatch match: one short arm per command (AGENTS.md, complexity exception).
    #[allow(clippy::too_many_lines)]
    fn apply(&mut self, cmd: Command) -> Result<Reply, CoreError> {
        match cmd {
            Command::ViewSet { view } => {
                if self.state.view != view {
                    self.state.view = view;
                    self.emit(Event::ViewChanged { view });
                }
            }
            Command::SidebarSet { open } => self.state.sidebar_open = open,
            Command::StreamPause | Command::StreamResume => {
                let paused = matches!(cmd, Command::StreamPause);
                if self.state.paused != paused {
                    self.state.paused = paused;
                    self.emit(Event::Paused { paused });
                }
            }
            Command::ScaleSet { scale } => {
                self.state.band_scale = scale;
                self.emit(Event::ScaleChanged { scale });
            }
            Command::MonitorViewport { monitor, window_s, mode, end_s } => {
                self.monitor_viewport(monitor, window_s, mode, end_s);
                self.sync_overview(monitor);
            }
            Command::MonitorZoom { monitor, factor, focal } => {
                if !(factor.is_finite() && factor > 0.0) {
                    return Err(CoreError::InvalidArgs("factor must be a positive number".into()));
                }
                let (spec, span) = (monitor.spec(), self.monitor_span(monitor));
                self.with_viewport(monitor, |v| v.zoom(spec, span, factor, focal.unwrap_or(1.0)));
                self.sync_overview(monitor);
                if monitor == crate::monitor::MonitorId::HeartDetail {
                    self.reveal_in_overview(monitor);
                }
            }
            Command::MonitorBookmarkAdd { monitor, end_s, window_s } => {
                if monitor.overview().is_none() {
                    return Err(CoreError::InvalidArgs(format!("{} has no overview bookmarks", monitor.name())));
                }
                let (v, span) = (self.state.monitors.viewport(monitor), self.monitor_span(monitor));
                let (_, shown_end) = v.range(span);
                let end = end_s.unwrap_or(shown_end);
                let spec = monitor.spec();
                let window = window_s.unwrap_or(v.window_s);
                if !(end.is_finite() && window.is_finite() && (spec.min_s..=spec.max_s).contains(&window)) {
                    return Err(CoreError::InvalidArgs(format!("end_s finite, window_s in [{}, {}]", spec.min_s, spec.max_s)));
                }
                let id = self.state.monitors.bookmark_add(monitor, end, window);
                return Ok(json!({ "id": id }));
            }
            Command::MonitorBookmarkGo { monitor, id } => {
                let b = self.state.monitors.bookmark(monitor, id).ok_or_else(|| CoreError::InvalidArgs(format!("no bookmark {id}")))?;
                if !b.available(self.monitor_span(monitor)) {
                    return Err(CoreError::InvalidArgs(format!("bookmark {id} is older than the retained data of {}", monitor.name())));
                }
                self.monitor_viewport(monitor, Some(b.window_s), Some(crate::monitor::ViewportMode::Inspect), Some(b.end_s));
                self.sync_overview(monitor);
                self.reveal_in_overview(monitor);
            }
            Command::MonitorBookmarkRemove { monitor, id } => {
                if !self.state.monitors.bookmark_remove(monitor, id) {
                    return Err(CoreError::InvalidArgs(format!("no bookmark {id}")));
                }
            }
            Command::MonitorPan { monitor, seconds } => {
                let span = self.monitor_span(monitor);
                self.with_viewport(monitor, |v| v.pan(span, seconds));
                // The HR timeline keeps the panned waveform window in view.
                if monitor == crate::monitor::MonitorId::HeartDetail {
                    self.reveal_in_overview(monitor);
                }
            }
            Command::MonitorHeart { waveform } => {
                if let Some(w) = waveform {
                    self.state.monitors.heart.waveform = w;
                }
                self.persist_settings();
            }
            Command::MonitorDisplay { electrodes, hidden_bands } => {
                if let Some(e) = electrodes {
                    self.state.monitors.bands.electrodes = e.into_iter().take(64).collect();
                }
                if let Some(h) = hidden_bands {
                    self.state.monitors.bands.hidden_bands = h;
                }
            }
            Command::MonitorRaw { mode, scale, electrodes } => {
                let r = &mut self.state.monitors.raw;
                r.mode = mode.unwrap_or(r.mode);
                r.scale = scale.unwrap_or(r.scale);
                if let Some(e) = electrodes {
                    r.electrodes = e.into_iter().take(64).collect();
                }
                self.persist_settings();
            }
            Command::MonitorMovement { traces, range_g } => {
                let r = &mut self.state.monitors.movement;
                r.range = range_g.unwrap_or(r.range);
                if let Some(t) = traces {
                    r.traces = t.into_iter().take(8).collect();
                }
                self.persist_settings();
            }
            Command::MonitorOptics { mode, lanes } => {
                let r = &mut self.state.monitors.optics;
                r.mode = mode.unwrap_or(r.mode);
                if let Some(e) = lanes {
                    r.lanes = e.into_iter().take(16).collect();
                }
                self.persist_settings();
            }
            Command::OpticsPresetSet { preset } => {
                self.set_optics_preset(&preset)?;
            }
            Command::MonitorPsd { range, electrodes } => {
                let d = &mut self.state.monitors.psd;
                d.range = range.unwrap_or(d.range);
                if let Some(e) = electrodes {
                    d.electrodes = e.into_iter().take(64).collect();
                }
                self.persist_settings();
            }
            Command::MonitorOverview { monitor, on } => {
                if monitor.overview().is_none() || monitor == crate::monitor::MonitorId::HeartDetail {
                    return Err(CoreError::InvalidArgs(format!(
                        "{} has no overview (bands, raw_eeg, histogram, psd, spectrogram, optics, movement)",
                        monitor.name()
                    )));
                }
                self.state.monitors.overview.insert(monitor, on);
                self.persist_settings();
            }
            Command::MonitorHistogram { range, electrodes } => {
                let d = &mut self.state.monitors.histogram;
                d.range = range.unwrap_or(d.range);
                if let Some(e) = electrodes {
                    d.electrodes = e.into_iter().take(64).collect();
                }
                self.persist_settings();
            }
            Command::MonitorSpectrogram { electrodes, db_min, db_max, auto } => {
                let lock = match (db_min, db_max, auto) {
                    (_, _, Some(true)) => None,
                    (Some(a), Some(b), _) if crate::monitor::db_range_ok(a, b) => Some((a, b)),
                    (None, None, _) => self.state.monitors.spectrogram.db_lock,
                    _ => return Err(CoreError::InvalidArgs("db_min < db_max, both finite in [-200, 200] (or auto=true)".into())),
                };
                let d = &mut self.state.monitors.spectrogram;
                d.db_lock = lock;
                if let Some(e) = electrodes {
                    d.electrodes = e.into_iter().take(64).collect();
                }
                self.persist_settings();
            }
            Command::AnalysisExclude { channel, confirm, remember } => {
                let dev = self.state.device.as_ref().ok_or_else(|| CoreError::Device("no device connected".into()))?;
                if !dev.channels.contains(&channel) {
                    return Err(CoreError::InvalidArgs(format!("unknown channel `{channel}`")));
                }
                if !confirm {
                    return Err(CoreError::InvalidArgs(format!(
                        "excluding {channel} affects feedback and all derived graphs (its raw signal is still recorded); pass confirm=true"
                    )));
                }
                self.state.analysis.exclude(&channel, remember);
                self.persist_settings();
            }
            Command::AnalysisInclude { channel } => {
                let dev = self.state.device.as_ref().ok_or_else(|| CoreError::Device("no device connected".into()))?;
                if !dev.channels.contains(&channel) {
                    return Err(CoreError::InvalidArgs(format!("unknown channel `{channel}`")));
                }
                let forgot = self.state.analysis.include(&channel);
                self.persist_settings();
                return Ok(json!({ "channel": channel, "forgot_remembered": forgot }));
            }
            Command::AnalysisHintDismiss => {
                if let Some(n) = self.state.analysis.hint.active.clone() {
                    self.state.analysis.hint.dismiss(&n);
                }
            }
            Command::AnalysisAckRestored => self.state.analysis.restored.clear(),
            Command::DeviceConnect { id } => {
                self.connect_during_session(&id)?;
                self.state.auto.suspended = false;
                self.persist_settings();
            }
            Command::DeviceDisconnect { end_session } => {
                if self.state.feedback.phase.active() {
                    if !end_session {
                        return Err(CoreError::InvalidArgs(
                            "a feedback session is running; disconnecting ends it. Pass end_session=true (the UI asks first)".into(),
                        ));
                    }
                    self.feedback(|t, o| t.stop("device disconnected by the user", o));
                }
                self.disconnect();
                self.state.auto.suspended = true;
                self.state.auto.stop();
                self.persist_settings();
            }
            Command::DeviceDialog { open } => {
                self.state.device_dialog = open;
                if open {
                    let mut started = Vec::new();
                    let mut errors = Vec::new();
                    for p in self.providers.iter_mut().filter(|p| p.can_scan()) {
                        match p.watch() {
                            Ok(()) => started.push(p.scheme()),
                            Err(e) => errors.push(format!("{}: {e}", p.scheme())),
                        }
                    }
                    return Ok(json!({ "open": true, "scanning": started, "errors": errors }));
                }
                for p in self.providers.iter_mut().filter(|p| p.can_scan()) {
                    p.stop_scan();
                }
                self.state.auto.burst_now();
                return Ok(json!({ "open": false, "scanning": self.scanning() }));
            }
            Command::DeviceScan { seconds } => {
                let secs = seconds.unwrap_or(8.0);
                if !(1.0..=60.0).contains(&secs) {
                    return Err(CoreError::InvalidArgs("seconds must be in [1, 60]".into()));
                }
                let mut started = Vec::new();
                let mut errors = Vec::new();
                for p in self.providers.iter_mut().filter(|p| p.can_scan()) {
                    match p.scan(secs) {
                        Ok(()) => started.push(p.scheme()),
                        Err(e) => errors.push(format!("{}: {e}", p.scheme())),
                    }
                }
                if started.is_empty() {
                    return Err(CoreError::Device(errors.join("; ")));
                }
                return Ok(json!({ "scanning": started, "seconds": secs, "errors": errors }));
            }
            Command::SimConfigure { seed, alpha_uv, noise_uv, mains_uv, mains_hz, dc_uv, hr_bpm, spo2_pct, hrv_ms } => {
                let check = |name: &str, v: Option<f64>, lo: f64, hi: f64| match v {
                    Some(x) if !(x.is_finite() && (lo..=hi).contains(&x)) => {
                        Err(CoreError::InvalidArgs(format!("{name} must be in [{lo}, {hi}]")))
                    }
                    _ => Ok(()),
                };
                check("alpha_uv", alpha_uv, 0.0, 200.0)?;
                check("noise_uv", noise_uv, 0.0, 200.0)?;
                check("mains_uv", mains_uv, 0.0, 1000.0)?;
                check("dc_uv", dc_uv, -5000.0, 5000.0)?;
                check("hr_bpm", hr_bpm, 40.0, 180.0)?;
                check("spo2_pct", spo2_pct, 80.0, 100.0)?;
                check("hrv_ms", hrv_ms, 0.0, 150.0)?;
                if mains_hz.is_some_and(|h| h != 50.0 && h != 60.0) {
                    return Err(CoreError::InvalidArgs("mains_hz must be 50 or 60".into()));
                }
                let c = &mut self.sim.config;
                c.seed = seed.unwrap_or(c.seed);
                c.alpha_uv = alpha_uv.unwrap_or(c.alpha_uv);
                c.noise_uv = noise_uv.unwrap_or(c.noise_uv);
                c.mains_uv = mains_uv.unwrap_or(c.mains_uv);
                c.mains_hz = mains_hz.unwrap_or(c.mains_hz);
                c.dc_uv = dc_uv.unwrap_or(c.dc_uv);
                c.hr_bpm = hr_bpm.unwrap_or(c.hr_bpm);
                c.spo2_pct = spo2_pct.unwrap_or(c.spo2_pct);
                c.hrv_ms = hrv_ms.unwrap_or(c.hrv_ms);
                // Reopen in place: a running recording / feedback session continues
                // (`.ai/contracts/feedback-disconnect.md`).
                let reconnect = self.state.device.as_ref().filter(|d| d.simulated).map(|d| d.id.clone());
                if let Some(id) = reconnect {
                    self.reconnect(&id)?;
                }
                return Ok(serde_json::to_value(self.sim.config).unwrap_or_default());
            }
            Command::FeedbackSetup { open } => self.state.feedback_setup = open,
            Command::AudioSet(patch) => {
                let r = crate::audio::set(&mut self.state, &patch);
                self.layers_pull();
                return r;
            }
            Command::VolumeSet(patch) => return crate::audio::set_volumes(&mut self.state, &patch),
            cmd @ (Command::LayersAdd { .. } | Command::LayersRemove { .. } | Command::LayersSet { .. } | Command::LayersReset) => {
                return self.layers_apply(cmd)
            }
            Command::StreamingSet(patch) => return crate::streaming::set(&mut self.state.streaming, &patch),
            cmd @ (Command::AiSet(_)
            | Command::AiInstall { .. }
            | Command::AiLoad { .. }
            | Command::AiUnload
            | Command::AiRemove { .. }) => return self.ai_apply(cmd),
            Command::HistoryImport(req) => return self.history_import(&req),
            Command::JobStart { command, params } => return self.job_start(&command, params),
            Command::JobCancel { id } => return self.job_cancel(id),
            Command::GuardSet { enabled } => {
                self.state.feedback.guard = enabled;
                self.layers_pull();
                return Ok(crate::audio::guard_status(&self.state));
            }
            Command::StabilitySet { window, difficulty, reset } => {
                use nf_feedback::StabilityConfig as S;
                if window.is_some_and(|w| !(S::MIN_WINDOW..=S::MAX_WINDOW).contains(&w)) {
                    return Err(CoreError::InvalidArgs(format!("window must be in [{}, {}]", S::MIN_WINDOW, S::MAX_WINDOW)));
                }
                if difficulty.is_some_and(|d| !(0.0..=S::MAX_DIFFICULTY).contains(&d)) {
                    return Err(CoreError::InvalidArgs(format!("difficulty must be in [0, {}]", S::MAX_DIFFICULTY)));
                }
                let st = &mut self.state.feedback.stability;
                if reset {
                    *st = S::default();
                }
                st.window = window.unwrap_or(st.window);
                st.difficulty = difficulty.unwrap_or(st.difficulty);
                let v = json!(*st);
                return Ok(v);
            }
            Command::ProtocolSet { id, minutes } => {
                let p = crate::protocols::find(&self.state.custom_protocols, &id)
                    .ok_or_else(|| CoreError::InvalidArgs(format!("unknown protocol `{id}`")))?;
                let (lo, hi) = crate::feedback::MINUTES;
                if minutes.is_some_and(|m| !(lo..=hi).contains(&m)) {
                    return Err(CoreError::InvalidArgs(format!("minutes must be in [{lo}, {hi}]")));
                }
                let fb = &mut self.state.feedback;
                if fb.protocol.id != p.id || minutes.is_some() {
                    fb.minutes = minutes.unwrap_or(p.default_minutes);
                }
                fb.protocol = p;
                fb.summary = None;
                self.layers_load();
            }
            Command::FeedbackStart { minutes, wall_clock_unix_ms } => {
                check_wall_clock(wall_clock_unix_ms)?; // before anything changes
                let (lo, hi) = crate::feedback::MINUTES;
                if let Some(m) = minutes {
                    if !(lo..=hi).contains(&m) {
                        return Err(CoreError::InvalidArgs(format!("minutes must be in [{lo}, {hi}]")));
                    }
                    self.state.feedback.minutes = m;
                }
                let dev = self.state.device.as_ref().map(|d| d.id.clone()).unwrap_or_default();
                self.live.fb_next = self.state.time + 1.0;
                self.feedback(|t, o| t.start(&dev, o));
                if self.state.feedback.phase.active() {
                    self.state.feedback_setup = false;
                    let id = self.state.feedback.protocol.id.clone();
                    self.recent_touch(&id);
                }
                // Every training is recorded (legacy behaviour); a manual
                // recording already running is kept as is.
                let replay = crate::replay::is_replay(&dev);
                if self.live.recorder.is_none() && self.state.feedback.phase.active() && !replay {
                    self.start_recording(wall_clock_unix_ms)?;
                    self.live.auto_recording = true;
                }
            }
            Command::FeedbackStop => self.feedback(|t, o| t.stop("stopped", o)),
            Command::FeedbackPause => self.feedback(|t, o| t.pause(o)),
            Command::FeedbackOverride { value } => {
                if value.is_some_and(|v| !v.is_finite() || !(0.0..=10.0).contains(&v)) {
                    return Err(CoreError::InvalidArgs("value must be in [0, 10]".into()));
                }
                self.state.feedback.feature_override = value;
            }
            Command::FeedbackResume => self.feedback(|t, o| t.resume(o)),
            Command::FeedbackKeepWaiting => self.state.feedback.keep_waiting().map_err(CoreError::InvalidArgs)?,
            Command::CalibrationStart { anyway } => {
                if !anyway && !self.state.feedback.fit_ready() {
                    let bad: Vec<String> = self.state.feedback.pads.iter().filter(|p| !p.good).map(|p| p.name.clone()).collect();
                    return Err(CoreError::InvalidArgs(format!(
                        "fit check not passed (needs {} s of good signal{}); pass anyway=true to start anyway",
                        crate::feedback::FIT_GREEN_S,
                        if bad.is_empty() { String::new() } else { format!("; check {}", bad.join(", ")) }
                    )));
                }
                self.state.feedback.always_staged = self.state.settings.always_staged;
                self.feedback(|t, o| t.calibrate(o));
            }
            Command::CalibrationSkip => self.feedback(|t, o| t.finish_calibration(o)).map_err(CoreError::InvalidArgs)?,
            Command::CalibrationReuse => self.feedback(|t, o| t.reuse(o)).map_err(CoreError::InvalidArgs)?,
            Command::ThresholdSet { percentile } => {
                if !(1..=99).contains(&percentile) {
                    return Err(CoreError::InvalidArgs("percentile must be in [1, 99]".into()));
                }
                let thr = self.state.feedback.set_percentile(percentile);
                return Ok(json!({ "percentile": percentile, "threshold": thr }));
            }
            Command::SimFaultAdd { kind, reconnect_after_s, clean_fraction, value, duration_s, channels } => {
                let kind =
                    crate::faults::FaultKind::build(kind, reconnect_after_s, clean_fraction, value).map_err(CoreError::InvalidArgs)?;
                return self.add_fault(kind, duration_s, channels);
            }
            Command::SimFaultClear { id } => {
                let before = self.state.faults.len();
                self.state.faults.retain(|f| id.is_some_and(|i| i != f.id));
                if id.is_some() && before == self.state.faults.len() {
                    return Err(CoreError::InvalidArgs(format!("no fault {}", id.unwrap_or_default())));
                }
            }
            Command::SimFault { bad_pads, dropout, motion, blink, clench, drowsy } => {
                let chans = self.state.device.as_ref().map(|d| d.channels.clone()).unwrap_or_default();
                let bad = bad_pads
                    .iter()
                    .map(|n| chans.iter().position(|c| c == n).ok_or_else(|| CoreError::InvalidArgs(format!("unknown pad `{n}`"))))
                    .collect::<Result<Vec<_>, _>>()?;
                self.live.fault = Fault { bad, dropout, motion, blink, clench, drowsy };
            }
            Command::ClockAdvance { seconds } => {
                if !(seconds.is_finite() && seconds > 0.0 && seconds <= MAX_ADVANCE_S) {
                    return Err(CoreError::InvalidArgs(format!("seconds must be in (0, {MAX_ADVANCE_S}]")));
                }
                let steps = (seconds / STEP_S).round().max(1.0) as u64;
                let target = self.state.time + seconds;
                for _ in 0..steps {
                    self.advance(seconds / steps as f64);
                }
                self.state.time = target; // no float drift
                return Ok(json!({ "time": self.state.time }));
            }
            Command::EventsDrain => return Ok(serde_json::to_value(self.drain_events()).unwrap_or_default()),
            Command::RecordingStart { wall_clock_unix_ms } => self.start_recording(wall_clock_unix_ms)?,
            Command::ProtocolSave { draft, replace } => return self.protocol_save(&draft, replace),
            Command::ProtocolDelete { id, confirm } => self.protocol_delete(&id, confirm)?,
            Command::HistoryDelete { id, confirm } => {
                if !confirm {
                    return Err(CoreError::InvalidArgs("deleting is permanent; pass confirm=true".into()));
                }
                if !self.store.delete(id).map_err(|e| CoreError::BadRequest(e.to_string()))? {
                    return Err(CoreError::InvalidArgs(format!("no session {id}")));
                }
                self.refresh_history();
            }
            Command::SettingsSet(p) => {
                let preset = p.athena_preset.clone();
                crate::settings::apply(&mut self.state.settings, &p).map_err(CoreError::InvalidArgs)?;
                if !self.state.settings.debug {
                    self.state.feedback.feature_override = None;
                }
                if preset.is_some() {
                    self.apply_saved_optics_preset();
                }
            }
            Command::RecoveryRestore => self.recover(true)?,
            Command::RecoveryDiscard => self.recover(false)?,
            Command::HistoryOpen { id } => {
                if self.state.feedback.phase.active() {
                    return Err(CoreError::BadRequest("end the training session first".into()));
                }
                self.connect(&format!("{}:{id}", crate::replay::SCHEME))?;
            }
            Command::HistoryNotes { id, notes } => self.set_notes(id, &notes)?,
            Command::MainsSet { mode } => {
                self.state.mains_mode = mode;
                if let Some(sig) = self.live.signal.as_mut() {
                    if sig.set_mode(mode) {
                        let (a, d) = (mains_name(sig.applied()).into(), mains_name(sig.detected()).into());
                        self.emit(Event::MainsChanged { applied: a, detected: d });
                    }
                }
                return Ok(self.signal_status());
            }
            Command::ChannelSet { channel } => {
                let names = self.state.device.as_ref().map(|d| d.channels.clone()).unwrap_or_default();
                let i = names
                    .iter()
                    .position(|n| *n == channel)
                    .ok_or_else(|| CoreError::InvalidArgs(format!("unknown channel `{channel}`; have {}", names.join(", "))))?;
                self.state.channel = i;
            }
            Command::RecordingStop => {
                self.stop_recording("stopped");
                return Ok(serde_json::to_value(&self.state.recording).unwrap_or_default());
            }
        }
        Ok(json!({ "ok": true }))
    }

    fn open(&mut self, id: &str) -> Result<Box<dyn DeviceSource>, CoreError> {
        let scheme = id.split(':').next().unwrap_or_default();
        if scheme == crate::replay::SCHEME {
            let n: u64 = id[scheme.len() + 1..].parse().map_err(|_| CoreError::InvalidArgs(format!("bad replay id `{id}`")))?;
            let s = self.store.get(n).map_err(|e| CoreError::BadRequest(e.to_string()))?;
            let s = s.ok_or_else(|| CoreError::InvalidArgs(format!("no session {n}")))?;
            return crate::replay::Replay::new(n, &s.device_json, &s.body)
                .map(|r| Box::new(r) as Box<dyn DeviceSource>)
                .map_err(CoreError::Device);
        }
        if scheme == self.sim.scheme() {
            return self.sim.open(id).map_err(CoreError::Device);
        }
        match self.providers.iter_mut().find(|p| p.scheme() == scheme) {
            Some(p) => p.open(id).map_err(CoreError::Device),
            None => Err(CoreError::Device(format!("no provider for `{id}`"))),
        }
    }

    fn connect(&mut self, id: &str) -> Result<(), CoreError> {
        let src = self.open(id)?; // fails before touching state
        self.disconnect();
        let info = src.info();
        self.live.signal = Some(Signal::new(&info, self.state.mains_mode));
        self.live.optics = crate::optics::Optics::new(&info);
        self.live.optical = crate::optical::Optical::new(&info);
        self.live.artifacts = Some(crate::artifacts::Artifacts::new(&info));
        self.live.side = Some(crate::side::Side::new(&info));
        self.emit(Event::Connected { id: info.id.clone() });
        self.state.link = Some(src.link());
        self.state.analysis.connect(&info.id, &info.channels);
        self.state.monitors.clear_bookmarks();
        self.state.device = Some(info);
        self.source = Some(src);
        self.apply_saved_optics_preset();
        Ok(())
    }

    /// `dialog` (Device dialog watch), `background` (auto-reconnect search),
    /// `timed` (`device.scan`) or `idle`.
    fn scan_mode(&self) -> &'static str {
        if self.state.device_dialog {
            "dialog"
        } else if self.state.auto.searching_since.is_some() {
            "background"
        } else if self.scanning().is_empty() {
            "idle"
        } else {
            "timed"
        }
    }

    /// The device to look for: the remembered one, while nothing is connected
    /// or while that same device's link is lost, unless the user disconnected.
    fn reconnect_target(&self) -> Option<String> {
        let a = &self.state.auto;
        let target = a.target.as_ref().filter(|_| !a.suspended)?;
        match (&self.state.device, &self.state.link) {
            (None, _) => Some(target.clone()),
            (Some(d), Some(LinkState::Lost { .. })) if &d.id == target => Some(target.clone()),
            _ => None,
        }
    }

    /// Contract `.ai/contracts/device-autoconnect.md`: remember the streaming
    /// device, keep the dialog's watch up, and while the remembered device is
    /// gone, scan in bursts and reconnect it (never any other device).
    fn auto_reconnect(&mut self, now: f64) {
        let connecting = matches!(self.state.link, Some(LinkState::Connecting));
        if let (Some(d), Some(LinkState::Streaming)) = (&self.state.device, &self.state.link) {
            // Simulators too (decision 2026-11-07): the last device the user chose.
            if self.state.auto.target.as_deref() != Some(d.id.as_str()) {
                self.state.auto.target = Some(d.id.clone());
                self.persist_settings();
            }
        }
        if self.state.device_dialog && !connecting && self.state.auto.take_rearm(now) {
            for p in self.providers.iter_mut().filter(|p| p.can_scan() && !p.scanning()) {
                p.watch().ok(); // errors show in provider_errors
            }
        }
        if connecting {
            return;
        }
        let Some(id) = self.reconnect_target() else {
            self.state.auto.stop();
            return;
        };
        self.state.auto.search(now);
        if self.device_list().iter().any(|d| d.id == id) {
            if self.state.auto.take_attempt(now) {
                let error = self.reconnect(&id).err().map(|e| e.to_string());
                self.emit(Event::AutoReconnect { id, error });
            }
            return;
        }
        if !self.state.device_dialog && self.state.auto.take_burst(now) {
            let scheme = crate::autoconnect::scheme(&id);
            for p in self.providers.iter_mut().filter(|p| p.can_scan() && p.scheme() == scheme) {
                p.scan(crate::autoconnect::BURST_S).ok();
            }
        }
    }

    /// `device.connect`. While a feedback session is open only its own
    /// device may connect, and it reopens in place so the session and its
    /// recording continue (`.ai/contracts/feedback-disconnect.md` rules 4–5).
    fn connect_during_session(&mut self, id: &str) -> Result<(), CoreError> {
        let f = &self.state.feedback;
        if !f.phase.active() {
            return self.connect(id);
        }
        match f.device.as_deref() {
            Some(d) if d == id => self.reconnect(id),
            Some(d) => Err(CoreError::InvalidArgs(format!(
                "a feedback session is waiting for {d}; end the session before connecting another device"
            ))),
            None => self.connect(id),
        }
    }

    /// Reopen the same device in place (keeps the recording and feedback
    /// session, which wait for this id), or connect it from scratch.
    fn reconnect(&mut self, id: &str) -> Result<(), CoreError> {
        if self.state.device.as_ref().is_some_and(|d| d.id == id) {
            let src = self.open(id)?;
            self.state.link = Some(src.link());
            self.source = Some(src);
            self.state.revision += 1;
            return Ok(());
        }
        self.connect(id)
    }

    fn disconnect(&mut self) {
        self.stop_recording("device disconnected");
        self.source = None;
        self.state.link = None;
        self.state.battery = None;
        self.live.signal = None;
        self.live.optics = None;
        self.live.optical = None;
        self.live.artifacts = None;
        self.live.side = None;
        self.state.bands.clear();
        self.state.monitors.follow_all();
        self.state.analysis.disconnect();
        self.state.monitors.clear_bookmarks();
        self.state.ai.blocked = None;
        if let Some(d) = self.state.device.take() {
            self.emit(Event::Disconnected { id: d.id });
        }
    }

    // Flat dispatch match: one short arm per query (AGENTS.md, complexity exception).
    #[allow(clippy::too_many_lines)]
    pub fn query(&self, q: &Query) -> Result<Reply, CoreError> {
        let s = &self.state;
        Ok(match q {
            Query::AppStatus => json!({
                "view": s.view,
                "sidebar_open": s.sidebar_open,
                "paused": s.paused,
                "scale": s.band_scale,
                "device": s.device.as_ref().map(|d| &d.id),
                "time": s.time,
                "revision": s.revision,
                "faults": s.faults,
            }),
            Query::ProtocolList => json!(crate::protocols::all(&s.custom_protocols)
                .iter()
                .map(|p| json!({ "protocol": p, "selected": p.id == s.feedback.protocol.id }))
                .collect::<Vec<_>>()),
            Query::ProtocolGet { id } => {
                let p = match id {
                    Some(id) => crate::protocols::find(&s.custom_protocols, id)
                        .ok_or_else(|| CoreError::InvalidArgs(format!("unknown protocol `{id}`")))?,
                    None => s.feedback.protocol.clone(),
                };
                json!(p)
            }
            Query::ProtocolRecent => layers_glue::recent(s),
            Query::LayersList => layers_glue::list(s),
            Query::ProtocolDraft { id } => {
                let p = match id {
                    Some(id) => crate::protocols::find(&s.custom_protocols, id)
                        .ok_or_else(|| CoreError::InvalidArgs(format!("unknown protocol `{id}`")))?,
                    None => s.feedback.protocol.clone(),
                };
                let (draft, notes) = crate::protocols::to_draft(&p);
                json!({ "draft": draft, "notes": notes })
            }
            Query::ProtocolValidate { draft, replace } => {
                let problems = crate::protocols::validate(draft, &s.custom_protocols, *replace);
                json!({ "ok": problems.is_empty(), "problems": problems })
            }
            Query::AudioStatus => crate::audio::status(s),
            Query::VolumeGet => crate::audio::volumes(s),
            Query::FeedbackTrust => {
                json!(crate::trust::build(crate::trust::rows_from_results(&s.feedback.results), s.feedback.marks.clone()))
            }
            Query::HistoryTrust { id } => json!(self.history_trust(*id)?),
            Query::AiStatus => crate::ai::status_json(&s.ai),
            Query::StreamingStatus => crate::streaming::status(&s.streaming, s.device.as_ref()),
            Query::HistoryImportPreview(req) => json!(self.import_prepare(req)?.preview()),
            Query::FeedbackStatus => {
                let f = &s.feedback;
                json!({
                    "protocol": f.protocol.id,
                    "minutes": f.minutes,
                    "percentile": f.percentile,
                    "stability": f.stability,
                    "phase": f.phase,
                    "fit": { "pads": f.pads, "green_s": f.green_for, "ready": f.fit_ready() },
                    "calibration": f.calibration,
                    "last_baseline": f.last_baseline().map(|b| json!({ "valid_s": b.valid_seconds, "wall_s": b.wall_seconds })),
                    "threshold": f.threshold(),
                    "played_s": f.played_s,
                    "total_s": f.total_s(),
                    "link_lost_s": f.link_lost_s(s.time),
                    "reconnect_prompt": f.reconnect_prompt,
                    "last": f.last(),
                    "summary": f.summary,
                    "message": f.message,
                })
            }
            Query::FeedbackResultGet { last } => {
                let r = &s.feedback.results;
                let n = last.unwrap_or(r.len()).min(r.len());
                json!(&r[r.len() - n..])
            }
            Query::ViewList => json!(View::ALL
                .iter()
                .map(|v| json!({ "id": v, "label": v.label(), "implemented": v.implemented(), "active": *v == s.view }))
                .collect::<Vec<_>>()),
            Query::FeedbackNerd => serde_json::to_value(crate::nerd::build(&s.feedback, s.time)).unwrap_or_default(),
            Query::SettingsGet => serde_json::to_value(crate::settings::Persisted::of(s)).unwrap_or_default(),
            Query::MonitorGet => self.monitor_json(),
            Query::BandsGet { scale } => self.bands_json(scale.unwrap_or(s.band_scale)),
            Query::DeviceList => serde_json::to_value(self.device_list()).unwrap_or_default(),
            Query::DeviceStatus => json!({
                "connected": s.device.is_some(),
                "link": s.link,
                "scanning": self.scanning(),
                "provider_errors": self.provider_errors(),
                "device": s.device,
                "battery": s.battery,
                "streaming": s.streaming.running(),
                "dialog_open": s.device_dialog,
                "scan_mode": self.scan_mode(),
                "auto_reconnect": {
                    "target": s.auto.target,
                    "suspended": s.auto.suspended,
                    "searching": s.auto.searching_since.is_some(),
                    "attempts": s.auto.attempts,
                    "next_scan_in_s": s.auto.next_scan_in(s.time),
                },
                "snapshots": s.bands.len(),
                "paused": s.paused,
            }),
            Query::RawGet { seconds, filtered } => self.raw_json(seconds.unwrap_or(1.0), filtered.unwrap_or(true))?,
            Query::AnalysisGet => self.analysis_json(),
            Query::PsdAverage { window_s, end_s, electrodes, max_hz } => {
                self.psd_average_json(*window_s, *end_s, electrodes.as_deref(), *max_hz)?
            }
            Query::PsdGet { channel, max_hz } => self.psd_json(channel.as_deref(), max_hz.unwrap_or(50.0))?,
            Query::HrGet => self.estimate_json(true)?,
            Query::Spo2Get => self.estimate_json(false)?,
            Query::PpgGet { seconds, end_s } => self.ppg_json(seconds.unwrap_or(5.0), *end_s)?,
            Query::OpticsGet { seconds, end_s } => self.optics_json(seconds.unwrap_or(5.0), *end_s)?,
            Query::OpticsPresetGet => self.optics_preset_json()?,
            Query::HeartGet { time_s } => self.heart_json(*time_s)?,
            Query::SignalStatus => self.signal_status(),
            Query::ArtifactStatus => {
                json!({ "connected": self.live.artifacts.is_some(), "status": self.live.artifacts.as_ref().map(|a| &a.status) })
            }
            Query::FeaturesGet => self.features_json()?,
            Query::HistogramGet { seconds, bins, half_range_uv, end_s } => {
                self.histogram_json(seconds.unwrap_or(2.0), bins.unwrap_or(64), half_range_uv.unwrap_or(100.0), *end_s)?
            }
            Query::SpectrogramGet { channel, seconds, max_hz } => {
                self.spectrogram_json(channel.as_deref(), seconds.unwrap_or(30.0), max_hz.unwrap_or(50.0))?
            }
            Query::RecordingStatus => json!({ "recording": s.recording }),
            Query::HistoryList => json!({ "location": self.state.history_location, "sessions": self.state.history }),
            Query::HistoryGet { id } => {
                let s = self.stored(*id)?;
                let records = nf_format::parse_body(&s.body).map_err(|e| CoreError::BadRequest(e.0))?;
                let feedback: Vec<_> = records
                    .iter()
                    .filter_map(|r| match r {
                        nf_format::Record::Feedback { ts, value, threshold, flags } => {
                            Some(json!({ "t": ts, "value": finite(*value), "threshold": finite(*threshold), "flags": flags }))
                        }
                        _ => None,
                    })
                    .collect();
                json!({ "meta": s.meta, "device": serde_json::from_str::<serde_json::Value>(&s.device_json).unwrap_or_default(), "records": records.len(), "feedback": feedback })
            }
            Query::JobStatus { id } => self.job_status(*id)?,
            Query::HistoryExport { id, format } => {
                let bytes = self.history_export(*id, *format)?;
                json!({ "id": id, "format": format, "extension": format.extension(), "bytes": bytes.len(), "base64": base64(&bytes) })
            }
            Query::RecordingExport { format, start } => {
                let (f, start) = self.recording_finished(*start)?;
                let bytes = export(f, *format, start).map_err(CoreError::BadRequest)?;
                json!({
                    "format": format,
                    "extension": format.extension(),
                    "bytes": bytes.len(),
                    "base64": base64(&bytes),
                })
            }
        })
    }

    /// Typed read access for views: connected device and its signal path.
    pub fn live_signal(&self) -> Option<(&nf_types::DeviceInfo, &Signal)> {
        self.signal().ok()
    }

    /// Typed read access for the HR+SpO2 view.
    /// AUX and accelerometer buffers of the connected device.
    pub fn side(&self) -> Option<&crate::side::Side> {
        self.live.side.as_ref()
    }

    pub fn optics(&self) -> Option<&crate::optics::Optics> {
        self.live.optics.as_ref()
    }

    /// Athena optical ring of the connected device.
    pub fn live_optical(&self) -> Option<(&nf_types::DeviceInfo, &crate::optical::Optical)> {
        Some((self.state.device.as_ref()?, self.live.optical.as_ref()?))
    }

    fn optics_or_err(&self) -> Result<&crate::optics::Optics, CoreError> {
        self.live.optics.as_ref().ok_or_else(|| CoreError::Device("connected device has no PPG (HR/SpO2: Muse 2 and Muse S only)".into()))
    }

    fn apply_device_info(&mut self, info: DeviceInfo) {
        if self.state.device.as_ref() == Some(&info) {
            return;
        }
        self.live.optics = crate::optics::Optics::new(&info);
        self.live.optical = crate::optical::Optical::new(&info);
        self.state.device = Some(info);
        self.state.revision += 1;
        self.apply_saved_optics_preset();
    }

    fn apply_saved_optics_preset(&mut self) {
        let preset = self.state.settings.athena_preset.clone();
        if preset.is_empty() {
            return;
        }
        if self.state.device.as_ref().is_some_and(|d| d.has_optics() && d.optics_preset.as_deref() != Some(preset.as_str())) {
            let _ = self.set_optics_preset(&preset);
        }
    }

    fn set_optics_preset(&mut self, preset: &str) -> Result<(), CoreError> {
        {
            let src = self.source.as_mut().ok_or_else(|| CoreError::Device("no device connected".into()))?;
            src.set_optics_preset(preset).map_err(CoreError::InvalidArgs)?;
        }
        self.state.settings.athena_preset = preset.to_owned();
        self.persist_settings();
        let info = self.source.as_ref().ok_or_else(|| CoreError::Device("no device connected".into()))?.info();
        self.live.optics = crate::optics::Optics::new(&info);
        self.live.optical = crate::optical::Optical::new(&info);
        self.state.device = Some(info);
        self.state.revision += 1;
        Ok(())
    }

    fn optics_or_ring(&self) -> Result<&crate::optical::Optical, CoreError> {
        self.live.optical.as_ref().ok_or_else(|| CoreError::Device("connected device has no Athena optics (Muse S Athena only)".into()))
    }

    fn optics_json(&self, seconds: f64, end_s: Option<f64>) -> Result<Reply, CoreError> {
        if !(seconds.is_finite() && seconds > 0.0 && seconds <= crate::optical::GET_MAX_S) {
            return Err(CoreError::InvalidArgs(format!("seconds must be in (0, {}]", crate::optical::GET_MAX_S)));
        }
        if end_s.is_some_and(|e| !e.is_finite()) {
            return Err(CoreError::InvalidArgs("end_s must be finite".into()));
        }
        let o = self.optics_or_ring()?;
        let names = self.state.device.as_ref().map(|d| d.optics_channels.clone()).unwrap_or_default();
        let newest = o.time.unwrap_or(0.0);
        let end = end_s.unwrap_or(newest);
        let need = (seconds * o.rate).ceil() as usize + 1;
        let skip = ((newest - end) * o.rate).round().max(0.0) as usize;
        let channels: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let samples = o.slice(i, skip, need);
                json!({ "lane": name, "index": i, "samples": samples, "n": samples.len() })
            })
            .collect();
        Ok(json!({
            "rate_hz": o.rate,
            "preset": self.state.device.as_ref().and_then(|d| d.optics_preset.clone()),
            "end_s": end,
            "seconds": seconds,
            "time": o.time,
            "unit": "counts",
            "note": "raw Athena optical ADC counts (names are labels, not wavelengths); not a medical measurement",
            "lanes": channels,
        }))
    }

    fn optics_preset_json(&self) -> Result<Reply, CoreError> {
        let d = self.state.device.as_ref().ok_or_else(|| CoreError::Device("no device connected".into()))?;
        if !d.has_optics() {
            return Err(CoreError::Device(format!("{} has no Athena optics", d.name)));
        }
        Ok(json!({
            "preset": d.optics_preset,
            "lanes": d.optics_channels,
            "rate_hz": d.optics_rate_hz,
            "saved": self.state.settings.athena_preset,
        }))
    }

    fn estimate_json(&self, hr: bool) -> Result<Reply, CoreError> {
        use crate::optics::Series;
        let o = self.optics_or_err()?;
        let series = if hr { Series::Hr } else { Series::Spo2 };
        let h = o.series(series);
        let cur = o.current_of(series);
        Ok(json!({
            "time": o.time,
            "unit": if hr { "bpm" } else { "%" },
            "value": cur.map(|e| e.value),
            "confidence": cur.map(|e| e.confidence),
            "min_confidence": series.min_confidence(),
            "mean": mean_json(o, series),
            // [time, value, confidence]; unreliable entries are listed (with
            // their confidence) but never drawn or averaged.
            "history": h.iter().map(|e| [e.time, e.value, e.confidence]).collect::<Vec<_>>(),
        }))
    }

    fn heart_json(&self, time_s: Option<f64>) -> Result<Reply, CoreError> {
        use crate::optics::Series;
        if time_s.is_some_and(|t| !t.is_finite()) {
            return Err(CoreError::InvalidArgs("time_s must be finite".into()));
        }
        let o = self.optics_or_err()?;
        let dev = self.state.device.as_ref();
        let m = &self.state.monitors;
        let vp = |id: crate::monitor::MonitorId| {
            let (v, span) = (m.viewport(id), self.monitor_span(id));
            let (a, b) = v.range(span);
            json!({ "window_s": v.window_s, "mode": if v.following() { "follow" } else { "inspect" }, "start_s": a, "end_s": b,
                "oldest_s": span.oldest_s, "newest_s": span.newest_s })
        };
        let cur = |s: Series| o.current_of(s).map(|e| json!({ "time": e.time, "value": e.value, "confidence": e.confidence }));
        let at = |s: Series, t: f64| o.at(s, t).map(|e| json!({ "time": e.time, "value": e.value, "confidence": e.confidence }));
        let wave = o.wave_span();
        Ok(json!({
            "device": dev.map(|d| d.name.clone()),
            "simulated": dev.is_some_and(|d| d.simulated),
            "ppg_channels": dev.map(|d| d.ppg_channels.clone()).unwrap_or_default(),
            "ppg_rate_hz": o.rate,
            "time": o.time,
            "view_time": o.view_time,
            "hr": cur(Series::Hr),
            "spo2": cur(Series::Spo2),
            "means": { "scope": if o.run().is_some() { "recording" } else { "hour" }, "since_s": o.run().map(|r| r.since),
                "hr": mean_json(o, Series::Hr), "spo2": mean_json(o, Series::Spo2) },
            "summary": { "hr_count": o.hr.len(), "spo2_count": o.spo2.len(), "history_s": crate::optics::HISTORY_S,
                "oldest_s": o.hr.front().map(|e| e.time).into_iter().chain(o.spo2.front().map(|e| e.time)).reduce(f64::min) },
            "detail": { "oldest_s": wave.map(|w| w.0), "newest_s": wave.map(|w| w.1), "retained_s": crate::optics::PPG_DETAIL_S,
                "bytes": o.wave_bytes(), "segments": o.waves.iter().map(crate::optics::Wave::segments).max().unwrap_or(0) },
            "waveform": m.heart.waveform,
            "timeline": vp(crate::monitor::MonitorId::HeartOverview),
            "pulse": vp(crate::monitor::MonitorId::HeartDetail),
            "cursor": time_s.map(|t| json!({ "time_s": t, "tolerance_s": crate::optics::READOUT_TOL_S,
                "hr": at(Series::Hr, t), "spo2": at(Series::Spo2, t) })),
        }))
    }

    fn ppg_json(&self, seconds: f64, end_s: Option<f64>) -> Result<Reply, CoreError> {
        if !(seconds.is_finite() && seconds > 0.0 && seconds <= PPG_GET_MAX_S) {
            return Err(CoreError::InvalidArgs(format!("seconds must be in (0, {PPG_GET_MAX_S}]")));
        }
        if end_s.is_some_and(|e| !e.is_finite()) {
            return Err(CoreError::InvalidArgs("end_s must be finite".into()));
        }
        let o = self.optics_or_err()?;
        let names = self.state.device.as_ref().map(|d| d.ppg_channels.clone()).unwrap_or_default();
        let end = end_s.or(o.time).unwrap_or(0.0);
        let max = (seconds * o.rate).ceil() as usize + 1;
        let channels: Vec<_> = names
            .iter()
            .zip(&o.waves)
            .map(|(c, w)| {
                let segs = w.slice(end - seconds, end, max);
                let samples: Vec<f32> = segs.iter().flat_map(|s| s.1.iter().copied()).collect();
                json!({ "channel": c, "samples": samples,
                    "segments": segs.iter().map(|(t, v)| json!({ "t0": t, "n": v.len() })).collect::<Vec<_>>() })
            })
            .collect();
        Ok(json!({ "time": o.time, "start_s": end - seconds, "end_s": end, "rate_hz": o.rate, "unit": "counts",
            "note": "raw optical sensor counts (not bpm); not a medical measurement", "channels": channels }))
    }

    fn channel_index(dev: &nf_types::DeviceInfo, channel: Option<&str>) -> Result<Option<usize>, CoreError> {
        channel
            .map(|c| {
                dev.channels
                    .iter()
                    .position(|n| n == c)
                    .ok_or_else(|| CoreError::InvalidArgs(format!("unknown channel `{c}`; have {}", dev.channels.join(", "))))
            })
            .transpose()
    }

    fn signal_status(&self) -> Reply {
        let Ok((dev, sig)) = self.signal() else {
            return json!({ "connected": false, "mains_mode": self.state.mains_mode });
        };
        let pads: Vec<_> = dev
            .channels
            .iter()
            .enumerate()
            .map(|(i, n)| json!({ "channel": n, "quality": sig.quality[i], "usable": sig.usable(i), "line_noise": sig.line_noise[i], "excluded": self.state.analysis.is_excluded(n) }))
            .collect();
        json!({
            "connected": true,
            "time": sig.time,
            "mains_mode": sig.mode(),
            "mains_detected": mains_name(sig.detected()),
            "mains_applied": mains_name(sig.applied()),
            "notch_locked": sig.locked(),
            "usable_threshold": nf_dsp::USABLE_QUALITY,
            "pads": pads,
        })
    }

    fn features_json(&self) -> Result<Reply, CoreError> {
        let (dev, sig) = self.signal()?;
        let usable: Vec<usize> = self.state.analysis.eligible(&dev.channels).into_iter().filter(|&i| sig.usable(i)).collect();
        let mut out = serde_json::Map::new();
        for id in nf_dsp::FEATURE_IDS {
            let vals: Vec<f64> = usable.iter().filter_map(|&i| nf_dsp::band_feature(id, &sig.bands_linear[i])).collect();
            let mean = (!vals.is_empty()).then(|| vals.iter().sum::<f64>() / vals.len() as f64);
            out.insert(id.into(), json!(mean));
        }
        let names: Vec<_> = usable.iter().map(|&i| &dev.channels[i]).collect();
        Ok(json!({ "time": sig.time, "usable_pads": names, "features": out }))
    }

    fn histogram_json(&self, seconds: f64, bins: usize, half_range: f64, end_s: Option<f64>) -> Result<Reply, CoreError> {
        if !(seconds.is_finite() && seconds > 0.0 && seconds <= crate::signal::BUFFER_S) {
            return Err(CoreError::InvalidArgs(format!("seconds must be in (0, {}]", crate::signal::BUFFER_S)));
        }
        if !(2..=512).contains(&bins) || !(half_range.is_finite() && (1.0..=10_000.0).contains(&half_range)) {
            return Err(CoreError::InvalidArgs("bins must be in [2, 512], half_range_uv in [1, 10000]".into()));
        }
        let (dev, sig) = self.signal()?;
        let n = (seconds * sig.rate).round() as usize;
        let channels: Vec<_> = dev
            .channels
            .iter()
            .enumerate()
            .filter(|(_, name)| !self.state.analysis.is_excluded(name))
            .map(|(i, name)| json!({ "channel": name, "counts": nf_dsp::histogram(&sig.last(i, n, true), bins, half_range) }))
            .collect();
        let excluded: Vec<_> = self.state.analysis.excluded.iter().collect();
        let newest = sig.time.unwrap_or(0.0);
        let end = end_s.filter(|e| e.is_finite()).map_or(newest, |e| e.min(newest));
        let sel = self.state.analysis.eligible_of(&dev.channels, &self.state.monitors.histogram.selected(&dev.channels));
        let pooled = crate::spectrum::histogram_pooled(sig, &sel, end - seconds, end, bins, half_range).map(|p| {
            json!({ "start_s": p.start, "end_s": p.end, "counts": p.counts, "samples": p.samples, "std_uv": p.std_uv,
                "channels": p.channels.iter().map(|&i| &dev.channels[i]).collect::<Vec<_>>() })
        });
        Ok(json!({ "time": sig.time, "bins": bins, "half_range_uv": half_range, "unit": "uV", "channels": channels,
            "pooled": pooled, "pooling": "samples of all selected eligible channels (each mean-removed); waveforms are not averaged",
            "excluded": excluded }))
    }

    fn spectrogram_json(&self, channel: Option<&str>, seconds: f64, max_hz: f64) -> Result<Reply, CoreError> {
        if !(max_hz.is_finite() && (1.0..=crate::signal::SPEC_MAX_HZ).contains(&max_hz)) {
            return Err(CoreError::InvalidArgs(format!("max_hz must be in [1, {}]", crate::signal::SPEC_MAX_HZ)));
        }
        let hist = crate::monitor::MonitorId::Spectrogram.history_s();
        if !(seconds.is_finite() && seconds > 0.0 && seconds <= hist) {
            return Err(CoreError::InvalidArgs(format!("seconds must be in (0, {hist}]")));
        }
        let (dev, sig) = self.signal()?;
        let chans = match Self::channel_index(dev, channel)? {
            Some(i) if self.state.analysis.is_excluded(&dev.channels[i]) => {
                return Err(CoreError::InvalidArgs(format!("{} is excluded from analysis (raw.get still has it)", dev.channels[i])));
            }
            Some(i) => vec![i],
            None => self.state.analysis.eligible_of(&dev.channels, &self.state.monitors.spectrogram.selected(&dev.channels)),
        };
        let end = sig.spec_times.back().copied().unwrap_or(0.0);
        let a = crate::spectrum::spectrogram_average(sig, &chans, end - seconds, end, max_hz);
        let names: Vec<_> = chans.iter().map(|&i| &dev.channels[i]).collect();
        Ok(json!({ "time": sig.time, "channels": names, "averaged": "linear power, then dB", "hop_s": SPEC_HOP_S, "df_hz": a.df,
            "unit": "dB re uV^2/Hz", "times": a.times, "columns": a.cols, "excluded": self.state.analysis.excluded }))
    }

    fn signal(&self) -> Result<(&nf_types::DeviceInfo, &Signal), CoreError> {
        match (&self.state.device, &self.live.signal) {
            (Some(d), Some(s)) => Ok((d, s)),
            _ => Err(CoreError::Device("no device connected".into())),
        }
    }

    fn raw_json(&self, seconds: f64, filtered: bool) -> Result<Reply, CoreError> {
        if !(seconds.is_finite() && seconds > 0.0 && seconds <= crate::signal::RAW_GET_MAX_S) {
            return Err(CoreError::InvalidArgs(format!("seconds must be in (0, {}]", crate::signal::RAW_GET_MAX_S)));
        }
        let (dev, sig) = self.signal()?;
        let n = (seconds * sig.rate).round() as usize;
        let channels: Vec<_> =
            dev.channels.iter().enumerate().map(|(i, name)| json!({ "channel": name, "samples": sig.last(i, n, filtered) })).collect();
        Ok(json!({ "time": sig.time, "rate_hz": sig.rate, "filtered": filtered, "unit": "uV", "channels": channels }))
    }

    fn psd_json(&self, channel: Option<&str>, max_hz: f64) -> Result<Reply, CoreError> {
        if !(max_hz.is_finite() && (1.0..=nf_dsp::MAX_PSD_HZ).contains(&max_hz)) {
            return Err(CoreError::InvalidArgs(format!("max_hz must be in [1, {}]", nf_dsp::MAX_PSD_HZ)));
        }
        let (dev, sig) = self.signal()?;
        Self::channel_index(dev, channel)?;
        let w = sig.window_len();
        let mut df = None;
        let mut out = Vec::new();
        if let Some(c) = channel.filter(|c| self.state.analysis.is_excluded(c)) {
            return Err(CoreError::InvalidArgs(format!("{c} is excluded from analysis (raw.get still has it)")));
        }
        for (i, name) in
            dev.channels.iter().enumerate().filter(|(_, n)| channel.is_none_or(|c| c == n.as_str()) && !self.state.analysis.is_excluded(n))
        {
            let Some(p) = nf_dsp::psd(&sig.last(i, w, true), sig.rate) else { continue };
            let keep = ((max_hz / p.df).floor() as usize + 1).min(p.power.len());
            df = Some(p.df);
            out.push(json!({
                "channel": name,
                "alpha_peak_hz": nf_dsp::peak_frequency(&p, 8.0, 13.0),
                "power": &p.power[..keep],
            }));
        }
        Ok(json!({ "time": sig.time, "df_hz": df, "unit": "uV^2/Hz", "channels": out, "excluded": self.state.analysis.excluded }))
    }

    /// Data range of a monitor: band history for Bands, else the monitor's
    /// longest window back from now.
    /// Data range a monitor's viewport may show (what `monitor.get` uses).
    pub fn monitor_span_of(&self, id: crate::monitor::MonitorId) -> crate::monitor::Span {
        self.monitor_span(id)
    }

    fn monitor_span(&self, id: crate::monitor::MonitorId) -> crate::monitor::Span {
        let s = &self.state;
        if let (crate::monitor::MonitorId::HeartOverview | crate::monitor::MonitorId::HeartDetail, Some(o)) =
            (id, self.live.optics.as_ref())
        {
            return heart_span(id, o, s.time, s.monitors.viewport(id).window_s);
        }
        match (id, s.bands.oldest(), s.bands.latest()) {
            (crate::monitor::MonitorId::Bands, Some(a), Some(b)) => crate::monitor::Span::new(a.time, b.time),
            // Raw EEG: the signal ring (`BUFFER_S`), ending at its newest sample.
            (crate::monitor::MonitorId::RawEeg, _, _) => {
                let newest = self.live.signal.as_ref().and_then(|g| g.time).unwrap_or(s.time);
                crate::rawtrace::raw_span(newest, s.monitors.raw.mode, s.monitors.viewport(id).window_s)
            }
            (crate::monitor::MonitorId::Movement, _, _) => self.movement_span(),
            (crate::monitor::MonitorId::Optics, _, _) => {
                let newest = self.live.optical.as_ref().and_then(|g| g.time).unwrap_or(s.time);
                crate::rawtrace::raw_span(newest, s.monitors.optics.mode, s.monitors.viewport(id).window_s)
            }
            (id, Some(a), Some(b)) if id.overview_host().is_some() => crate::monitor::Span::new(a.time, b.time),
            (crate::monitor::MonitorId::Spectrogram, _, _) => {
                let g = self.live.signal.as_ref();
                let newest = g.and_then(|g| g.spec_times.back().copied()).unwrap_or(s.time);
                let oldest = g.and_then(|g| g.spec_times.front().copied()).unwrap_or(newest);
                crate::monitor::Span::new(oldest, newest)
            }
            (crate::monitor::MonitorId::Psd | crate::monitor::MonitorId::Histogram, _, _) => {
                let newest = self.live.signal.as_ref().and_then(|g| g.time).unwrap_or(s.time);
                crate::monitor::Span::new((newest - crate::signal::BUFFER_S).max(0.0), newest)
            }
            _ => crate::monitor::Span::new((s.time - id.spec().max_s).max(0.0), s.time),
        }
    }

    /// The accelerometer ring: oldest to newest sample.
    fn movement_span(&self) -> crate::monitor::Span {
        let now = self.state.time;
        let acc = self.live.side.as_ref().map(|s| &s.accel);
        let newest = acc.and_then(|a| a.back()).map_or(now, |a| a.0);
        let oldest = acc.and_then(|a| a.front()).map_or(newest, |a| a.0);
        crate::monitor::Span::new(oldest.min(newest), newest)
    }

    fn with_viewport(&mut self, id: crate::monitor::MonitorId, f: impl FnOnce(&mut crate::monitor::Viewport)) {
        let mut v = self.state.monitors.viewport(id);
        f(&mut v);
        self.state.monitors.set(id, v);
    }

    fn monitor_viewport(
        &mut self,
        id: crate::monitor::MonitorId,
        window_s: Option<f64>,
        mode: Option<crate::monitor::ViewportMode>,
        end_s: Option<f64>,
    ) {
        let (spec, span) = (id.spec(), self.monitor_span(id));
        self.with_viewport(id, |v| {
            if let Some(w) = window_s {
                v.set_window(spec, w);
            }
            match mode {
                Some(crate::monitor::ViewportMode::Follow) => v.follow(),
                Some(crate::monitor::ViewportMode::Inspect) => v.inspect(span, end_s),
                None if end_s.is_some() => v.inspect(span, end_s),
                None => {}
            }
        });
    }

    /// Keep a host and its overview coherent: an explicit host Follow also
    /// re-engages the overview's Follow (the shade cannot walk off the
    /// right edge), and the overview is never narrower than the host
    /// window. Only this host's overview is touched.
    fn sync_overview(&mut self, host: crate::monitor::MonitorId) {
        let Some(oid) = host.overview() else { return };
        let hv = self.state.monitors.viewport(host);
        let ospec = oid.spec();
        self.with_viewport(oid, |o| {
            if hv.following() {
                o.follow();
            }
            if o.window_s < hv.window_s {
                o.set_window(ospec, hv.window_s * 1.5);
            }
        });
    }

    /// After a jump: pan the host's overview so the jumped-to window shows.
    fn reveal_in_overview(&mut self, host: crate::monitor::MonitorId) {
        let Some(oid) = host.overview() else { return };
        let (hv, hspan) = (self.state.monitors.viewport(host), self.monitor_span(host));
        let (hs, he) = hv.range(hspan);
        let ospan = self.monitor_span(oid);
        let ov = self.state.monitors.viewport(oid);
        let (os, oe) = ov.range(ospan);
        if hs >= os && he <= oe {
            return;
        }
        let end = he + (ov.window_s - (he - hs)).max(0.0) / 2.0;
        self.with_viewport(oid, |o| o.inspect(ospan, Some(end)));
    }

    fn monitor_json(&self) -> Reply {
        let m = &self.state.monitors;
        let views: serde_json::Map<String, serde_json::Value> = crate::monitor::MonitorId::ALL
            .into_iter()
            .map(|id| {
                let (v, spec, span) = (m.viewport(id), id.spec(), self.monitor_span(id));
                let (a, b) = v.range(span);
                let mode = if v.following() { "follow" } else { "inspect" };
                (
                    id.name().to_owned(),
                    serde_json::json!({ "window_s": v.window_s, "mode": mode, "start_s": a, "end_s": b,
                        "presets": spec.presets, "min_s": spec.min_s, "max_s": spec.max_s, "history_s": id.history_s() }),
                )
            })
            .collect();
        let overview: serde_json::Map<String, serde_json::Value> =
            crate::monitor::MonitorId::WITH_OVERVIEW.into_iter().map(|id| (id.name().to_owned(), m.overview_on(id).into())).collect();
        let bookmarks: serde_json::Map<String, serde_json::Value> = crate::monitor::MonitorId::WITH_OVERVIEW
            .into_iter()
            .chain([crate::monitor::MonitorId::HeartDetail])
            .map(|id| {
                let span = self.monitor_span(id);
                let list: Vec<_> = m
                    .bookmarks_of(id)
                    .iter()
                    .map(|b| serde_json::json!({ "id": b.id, "end_s": b.end_s, "window_s": b.window_s, "available": b.available(span) }))
                    .collect();
                (id.name().to_owned(), list.into())
            })
            .collect();
        serde_json::json!({ "monitors": views, "bookmarks": bookmarks, "bands": m.bands, "raw": m.raw, "optics": m.optics, "movement": m.movement, "psd": m.psd, "histogram": m.histogram,
            "spectrogram": m.spectrogram, "heart": m.heart, "overview": overview, "scale": self.state.band_scale })
    }

    fn analysis_json(&self) -> Reply {
        let a = &self.state.analysis;
        let chans = self.state.device.as_ref().map(|d| d.channels.clone()).unwrap_or_default();
        let rows: Vec<_> = chans
            .iter()
            .map(|n| json!({ "channel": n, "excluded": a.is_excluded(n), "remembered": a.is_remembered(n), "eligible": !a.is_excluded(n) }))
            .collect();
        json!({
            "device": a.device,
            "channels": rows,
            "excluded_count": a.excluded.len(),
            "eligible_count": chans.len() - a.excluded.len(),
            "restored": a.restored,
            "hint": a.hint.active,
            "raw_keeps_all_channels": true,
        })
    }

    /// Visible PSD epoch `(start, end)` for the core (MCP/CLI): the PSD
    /// viewport (Inspect end or newest sample).
    pub fn psd_epoch(&self) -> Option<(f64, f64)> {
        let id = crate::monitor::MonitorId::Psd;
        self.live.signal.as_ref()?.time?;
        Some(self.state.monitors.viewport(id).range(self.monitor_span(id)))
    }

    fn psd_average_json(
        &self,
        window_s: Option<f64>,
        end_s: Option<f64>,
        electrodes: Option<&[String]>,
        max_hz: Option<f64>,
    ) -> Result<Reply, CoreError> {
        let (dev, sig) = self.signal()?;
        let spec = crate::monitor::MonitorId::Psd.spec();
        if window_s.is_some_and(|w| !(w.is_finite() && (spec.min_s..=spec.max_s).contains(&w))) {
            return Err(CoreError::InvalidArgs(format!("window_s must be in [{}, {}]", spec.min_s, spec.max_s)));
        }
        let max_hz = max_hz.unwrap_or(self.state.monitors.psd.range.max_hz());
        if !(max_hz.is_finite() && (1.0..=100.0).contains(&max_hz)) {
            return Err(CoreError::InvalidArgs("max_hz must be in [1, 100]".into()));
        }
        let (start, end) = self.psd_epoch().unwrap_or_default();
        let end = end_s.filter(|e| e.is_finite()).unwrap_or(end);
        let w = window_s.unwrap_or(end - start);
        let sel = match electrodes {
            Some(e) if !e.is_empty() => {
                for n in e {
                    if !dev.channels.contains(n) {
                        return Err(CoreError::InvalidArgs(format!("unknown channel `{n}`")));
                    }
                }
                crate::monitor::select(e, &dev.channels)
            }
            _ => self.state.monitors.psd.selected(&dev.channels),
        };
        let use_ch = self.state.analysis.eligible_of(&dev.channels, &sel);
        let names = |v: &[usize]| v.iter().map(|&i| dev.channels[i].clone()).collect::<Vec<_>>();
        let excluded: Vec<_> = sel.iter().filter(|i| !use_ch.contains(i)).map(|&i| dev.channels[i].clone()).collect();
        let base = json!({ "start_s": end - w, "end_s": end, "selected": names(&sel), "excluded": excluded, "unit": "dB re 1 uV^2/Hz (10*log10 of the mean linear PSD)" });
        let Some(a) = crate::spectrum::average(sig, &use_ch, end - w, end) else {
            let reason =
                if use_ch.is_empty() { "no eligible electrode selected" } else { "no complete gap-free 1 s segment in this window" };
            let mut b = base;
            b["unavailable"] = json!(reason);
            return Ok(b);
        };
        let keep = ((max_hz / a.df).floor() as usize + 1).min(a.power.len());
        let mut b = base;
        b["df_hz"] = json!(a.df);
        b["segments"] = json!(a.segments);
        b["channels"] = json!(names(&a.channels));
        b["db"] = json!(&a.db()[..keep]);
        b["power_uv2_hz"] = json!(&a.power[..keep]);
        b["peak_hz"] = json!(a.peak(8.0, 13.0));
        Ok(b)
    }

    fn bands_json(&self, scale: BandScale) -> Reply {
        let (Some(dev), Some(snap)) = (&self.state.device, self.state.bands.latest()) else {
            return json!({ "time": null, "scale": scale, "channels": [] });
        };
        let channels: Vec<_> = dev
            .channels
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let mut m = serde_json::Map::new();
                m.insert("channel".into(), json!(name));
                if self.state.analysis.is_excluded(name) {
                    m.insert("excluded".into(), json!(true));
                    return serde_json::Value::Object(m);
                }
                for b in Band::ALL {
                    let v = match scale {
                        BandScale::Absolute => snap.power(i, b),
                        BandScale::Relative => snap.relative(i, b),
                    };
                    m.insert(b.name().to_lowercase(), json!(v));
                }
                serde_json::Value::Object(m)
            })
            .collect();
        json!({ "time": snap.time, "scale": scale, "channels": channels })
    }
}

/// Blink bump amplitude (µV) and width (samples) injected by `sim.fault blink`.
const BLINK_UV: f64 = 300.0;
const BLINK_SAMPLES: f64 = 28.0;
/// Jaw-clench EMG (µV at 37 Hz) on temporal pads.
const CLENCH_UV: f64 = 20.0;
/// Drowsy delta (µV at 2 Hz) on every pad.
const DROWSY_UV: f64 = 10.0;
/// Head nod amplitude (g at 2 Hz) on the accelerometer.
const MOTION_G: f64 = 0.3;

/// Simulated artifacts (`sim.fault motion/blink/clench`).
fn inject_artifacts(f: &Fault, dev: &DeviceInfo, eeg: &mut [EegPacket], accel: &mut [nf_types::AccelPacket]) {
    let rate = dev.sample_rate_hz;
    let is = |e: u16, names: &[&str]| dev.channels.get(usize::from(e)).is_some_and(|c| names.contains(&c.as_str()));
    for p in eeg.iter_mut() {
        let (blink, clench) =
            (f.blink && is(p.electrode, &["AF7", "AF8", "F5", "F6"]), f.clench && is(p.electrode, &["TP9", "TP10", "CP3", "CP4"]));
        let n = p.samples.len();
        for (k, x) in p.samples.iter_mut().enumerate() {
            let t = p.time - (n - 1 - k) as f64 / rate;
            if blink {
                // One ~110 ms half-sine bump every 2 s (inside one 125 ms detector bin).
                let i = ((t.rem_euclid(2.0) - 0.38) * rate).round();
                if (0.0..BLINK_SAMPLES).contains(&i) {
                    *x += (BLINK_UV * (std::f64::consts::PI * i / BLINK_SAMPLES).sin()) as f32;
                }
            }
            if clench {
                *x += (CLENCH_UV * (std::f64::consts::TAU * 37.0 * t).sin()) as f32;
            }
        }
    }
    if f.drowsy {
        inject_drowsy(rate, eeg);
    }
    if f.motion {
        let rate = dev.accel_rate_hz.unwrap_or(52.0);
        for p in accel.iter_mut() {
            let n = p.samples.len();
            for (k, s) in p.samples.iter_mut().enumerate() {
                let t = p.time - (n - 1 - k) as f64 / rate;
                s[2] += (MOTION_G * (std::f64::consts::TAU * 2.0 * t).sin()) as f32;
            }
        }
    }
}

fn inject_drowsy(rate: f64, eeg: &mut [EegPacket]) {
    for p in eeg.iter_mut() {
        let n = p.samples.len();
        for (k, x) in p.samples.iter_mut().enumerate() {
            let t = p.time - (n - 1 - k) as f64 / rate;
            *x += (DROWSY_UV * (std::f64::consts::TAU * 2.0 * t).sin()) as f32;
        }
    }
}

fn finite(v: f32) -> Option<f32> {
    v.is_finite().then_some(v)
}
