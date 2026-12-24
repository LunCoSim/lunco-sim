//! What a plot on a diagram shows: a `lunco-canvas` scene node of the kind
//! [`PLOT_NODE_KIND`] with a [`PlotNodeData`] payload, like Simulink's "Scope"
//! block. The diagram's owner reads the samples and draws the curve.

use serde::{Deserialize, Serialize};

/// `Node::kind` of a plot.
pub const PLOT_NODE_KIND: &str = "lunco.viz.plot";

/// How a plot tile chooses its sim entity. Two distinct policies,
/// kept as an enum (rather than two optional fields) so the type
/// system enforces "exactly one mode is active" — there is no
/// representable state for a tile that's both pinned and per-doc.
///
/// * [`PlotBinding::Pinned`] — Telemetry-bound. The user explicitly
///   chose a specific sim entity; samples come from that entity
///   only, even if other sims publish the same signal name.
/// * [`PlotBinding::Doc`] — Source-backed. The tile belongs to a
///   document, not to a specific sim. Resolved to the document's
///   currently bound sim entity whenever it is drawn, so it survives sim
///   restart, tab switches and re-projection without a rebind op.
///
/// JSON encoding uses `#[serde(untagged)]`: discrimination is by
/// field presence, not a tag — `{ "entity": 42 }` → `Pinned`,
/// `{ "doc_id": 7 }` → `Doc`. Pre-enum scenes (which carried only
/// `entity`) read back as `Pinned` unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PlotBinding {
    /// Pinned to a specific Bevy entity (Telemetry path). `entity`
    /// is the raw `Entity::to_bits()` value; `0` is the unbound
    /// sentinel (`Entity::try_from_bits(0)` returns `None`).
    Pinned { entity: u64 },
    /// Resolved at fetch time from the document's bound sim entity.
    /// `doc_id` is `DocumentId::raw()` — kept as bare `u64` so
    /// `lunco-viz` doesn't depend on `lunco-doc`.
    Doc { doc_id: u64 },
}

impl PlotBinding {
    /// The explicit "not bound to anything yet" binding.
    ///
    /// There is deliberately **no `Default` impl**: a plot tile always
    /// has to say which policy it is under, so a caller that genuinely
    /// wants an unbound pinned tile has to name it. `entity = 0` is not
    /// a live entity — `Entity::try_from_bits(0)` is `None` because the
    /// generation field is non-zero for every real id — so both the
    /// producer and the visual resolve this to "no samples" rather than
    /// to some other sim's entity.
    pub const UNBOUND: Self = PlotBinding::Pinned { entity: 0 };

    /// Entity bits if this binding is [`PlotBinding::Pinned`], else
    /// `None`. Used by "is this signal the currently-pinned one?"
    /// checkmark UI which only makes sense in pinned mode — a Doc-
    /// bound tile has no specific entity to compare against from
    /// the user's perspective.
    pub fn pinned_entity(&self) -> Option<u64> {
        match self {
            PlotBinding::Pinned { entity } => Some(*entity),
            PlotBinding::Doc { .. } => None,
        }
    }
}

/// Per-node persisted payload. Stored in `Node::data` as JSON so the
/// scene serialiser handles round-trips without knowing about plots.
/// The [`PlotBinding`] enum is flattened so the JSON keys stay
/// top-level (`entity` or `doc_id` alongside `signal_path`/`title`)
/// — same wire shape as before the refactor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlotNodeData {
    /// How this tile picks its sim entity. See [`PlotBinding`].
    #[serde(flatten)]
    pub binding: PlotBinding,
    /// Signal path (e.g. `"P.y"`).
    pub signal_path: String,
    /// Display label. Defaults to `signal_path` when empty.
    #[serde(default)]
    pub title: String,
}

impl Default for PlotNodeData {
    /// The empty **stub tile**: no signal, no title, explicitly
    /// [`PlotBinding::UNBOUND`].
    ///
    /// This is not a compatibility fallback for a payload that *had* a
    /// binding — it is the payload of a tile that has none yet (a
    /// wrong-type / missing `NodeData`), and it renders as
    /// "(unbound plot)". Never use it to stand in for a binding you
    /// failed to read off an existing tile: guessing `Pinned` there
    /// silently demotes a `Doc`-bound tile.
    fn default() -> Self {
        Self {
            binding: PlotBinding::UNBOUND,
            signal_path: String::new(),
            title: String::new(),
        }
    }
}
