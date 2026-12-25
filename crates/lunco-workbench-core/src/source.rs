//! Source-view contracts shared by browsers and the concrete source viewer.

use bevy::ecs::reflect::ReflectEvent;
use bevy::reflect::std_traits::ReflectDefault;
use lunco_core::Command;

/// Source address carried between browser and authoring panels.
/// Native addresses remain typed until the consumer uses the storage owner's
/// file-URI encoder; logical asset identities already use URI syntax.
#[derive(Clone, Debug)]
pub enum SourceDragPayload {
    /// An address in a registered asset namespace.
    Registered(String),
    /// A native file supplied by a Twin browser or the operating system.
    Native(std::path::PathBuf),
}

/// Open a registered asset as read-only text in the source viewer.
#[Command(default, window)]
pub struct OpenSourceView {
    /// Stable Twin source URI or engine-library path.
    pub asset_path: String,
}

/// Open an ephemeral generated document in the read-only source viewer.
#[Command(default, window)]
pub struct OpenEphemeralSource {
    /// URI shown as the document identity.
    pub uri: String,
    /// Complete generated source text.
    pub text: String,
}

/// Open one file belonging to an open Twin in the editable source panel.
#[Command(default, window)]
pub struct OpenTwinSource {
    /// Absolute root of the already-open Twin.
    pub twin_root: String,
    /// File path relative to that root.
    pub relative_path: String,
    /// Keep the file open when another preview is selected.
    pub pinned: bool,
    /// Whether opening the source should focus its tab.
    #[serde(default)]
    pub focus: Option<bool>,
    /// The line to go to, counted from 1; none leaves the caret where it is.
    #[serde(default)]
    pub line: Option<u32>,
}

/// Files whose text in the source editor differs from what is on disk. The editor
/// owns it; whoever starts work that reads the saved files asks it.
#[derive(bevy::prelude::Resource, Default, Debug, PartialEq, Eq)]
pub struct UnsavedSources(pub std::collections::BTreeSet<std::path::PathBuf>);

/// Persist an editable source buffer, optionally refreshing its owning domain.
///
/// The file must be a safe relative path inside an open Twin; otherwise the
/// command is rejected. The file is written whether or not a source tab shows
/// it; a failed write with no tab is reported in Recent Events.
#[Command(default, window)]
pub struct SaveSourceText {
    /// Absolute root of the already-open Twin.
    pub twin_root: String,
    /// File path relative to that root.
    pub relative_path: String,
    /// Complete UTF-8 source text.
    pub text: String,
    /// Re-dispatch the owning document open operation after writing.
    pub update: bool,
}

/// Return whether a path belongs to the generic source-only text viewer.
pub fn is_source_only_text_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| matches!(extension.to_ascii_lowercase().as_str(), "rhai" | "wesl"))
}
