//! Session ↔ layer stack: the `layers.*` commands, seeding on protocol
//! choice, and the first-layer mapping onto the audio / guard slots
//! (see [`crate::layers`]).

use super::Session;
use crate::layers::{self, Caps, LayerConfig, LayerKind};
use crate::{CoreError, Reply};
use serde_json::json;

fn bad(e: String) -> CoreError {
    CoreError::InvalidArgs(e)
}

impl Session {
    fn layer_caps(&self) -> Caps {
        Caps::of(&self.state.feedback.protocol)
    }

    /// Stack → audio / guard slots (after a layer edit).
    fn layers_push(&mut self) {
        let caps = self.layer_caps();
        let st = &mut self.state;
        layers::push(&st.layers, &mut st.audio, &mut st.feedback.guard, &mut st.music_dir, caps);
    }

    /// Audio / guard slots → stack (after `audio.set` / `guard.set`).
    pub(super) fn layers_pull(&mut self) {
        let st = &mut self.state;
        layers::pull(&mut st.layers, &st.audio, st.feedback.guard, st.music_dir.as_deref(), &st.feedback.protocol);
    }

    /// Show the selected protocol's stack (`protocol.set`): the remembered
    /// one, else the template.
    pub(super) fn layers_load(&mut self) {
        self.state.load_layers();
    }

    /// Drop the remembered stack of a deleted protocol.
    pub(super) fn layers_forget(&mut self, id: &str) {
        layers::forget(&mut self.state.saved_layers, id);
    }

    /// Mark a protocol as used (a session started with it).
    pub(super) fn recent_touch(&mut self, id: &str) {
        layers::touch_recent(&mut self.state.recent_protocols, id);
    }

    pub(super) fn recent_forget(&mut self, id: &str) {
        self.state.recent_protocols.retain(|r| r != id);
    }

    /// The `layers.add` / `layers.remove` / `layers.set` / `layers.reset` commands.
    pub(super) fn layers_apply(&mut self, cmd: crate::Command) -> Result<Reply, CoreError> {
        use crate::Command as C;
        let reply = match cmd {
            C::LayersAdd { kind, settings } => {
                let cfg = settings.apply(&LayerConfig::default_for(kind, &self.state.feedback.protocol)).map_err(bad)?;
                let id = self.state.layers.add(cfg).map_err(bad)?;
                json!({ "id": id })
            }
            C::LayersRemove { id } => {
                let l = self.state.layers.remove(id).map_err(bad)?;
                json!({ "removed": l })
            }
            C::LayersSet { id, settings } => json!(self.state.layers.configure(id, &settings).map_err(bad)?),
            _ => {
                let id = self.state.feedback.protocol.id.clone();
                self.layers_forget(&id);
                self.state.reseed_layers();
                self.layers_push();
                return Ok(json!({ "seeded_from": self.state.layers.seeded_from }));
            }
        };
        self.layers_push();
        layers::remember(&mut self.state.saved_layers, &self.state.layers);
        Ok(reply)
    }
}

/// `layers.list`: sections in display order, each with its layers.
pub fn list(s: &crate::AppState) -> Reply {
    let sections: Vec<_> = LayerKind::ALL
        .iter()
        .map(|k| {
            let layers: Vec<_> = s
                .layers
                .of_kind(*k)
                .map(|l| {
                    let c = &l.config;
                    json!({ "id": l.id, "layer": l, "summary": c.summary(), "sentence": c.sentence(), "chips": c.chips() })
                })
                .collect();
            json!({ "kind": k, "label": k.label(), "layers": layers, "can_add": s.layers.count(*k) < layers::MAX_PER_KIND })
        })
        .collect();
    json!({ "setup_open": s.feedback_setup, "seeded_from": s.layers.seeded_from, "sections": sections })
}

/// `protocol.recent`: the last used protocols, newest first, still existing.
pub fn recent(s: &crate::AppState) -> Reply {
    let list: Vec<_> =
        s.recent_protocols.iter().filter_map(|id| crate::protocols::find(&s.custom_protocols, id)).take(layers::RECENT_SHOWN).collect();
    json!(list)
}
