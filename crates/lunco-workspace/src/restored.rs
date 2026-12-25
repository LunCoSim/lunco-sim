//! What the commands that restore a session's documents say about a document.

use bevy::prelude::Reflect;
use lunco_doc::DocumentOrigin;

use crate::DocumentRuntimeOwner;

/// The origin a restored document gets.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, Reflect)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum RestoredOrigin {
    Untitled { name: String },
    Bundled { filename: String },
    File { path: String, writable: bool },
}

impl RestoredOrigin {
    /// The restorable form of `origin`; `None` for a file path that is not
    /// UTF-8 text.
    pub fn of(origin: &DocumentOrigin) -> Option<Self> {
        Some(match origin {
            DocumentOrigin::Untitled { name } => Self::Untitled { name: name.clone() },
            DocumentOrigin::Bundled { filename } => Self::Bundled {
                filename: filename.clone(),
            },
            DocumentOrigin::File { path, writable } => Self::File {
                path: path.to_str()?.to_owned(),
                writable: *writable,
            },
        })
    }

    pub fn into_origin(self) -> DocumentOrigin {
        match self {
            Self::Untitled { name } => DocumentOrigin::Untitled { name },
            Self::Bundled { filename } => DocumentOrigin::Bundled { filename },
            Self::File { path, writable } => DocumentOrigin::File {
                path: path.into(),
                writable,
            },
        }
    }
}

/// The lifetime a restored document is admitted under: the owner of the
/// workspace-state file that holds the snapshot.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, Reflect)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum RestoredOwner {
    Application,
    Twin { twin: u64 },
}

impl RestoredOwner {
    /// The restorable form of `owner`; `None` for a replicated owner, which
    /// no local state file holds.
    pub fn of(owner: &DocumentRuntimeOwner) -> Option<Self> {
        match owner {
            DocumentRuntimeOwner::Application => Some(Self::Application),
            DocumentRuntimeOwner::LocalTwin(twin) => Some(Self::Twin { twin: twin.raw() }),
            DocumentRuntimeOwner::Replicated(_) => None,
        }
    }

    pub fn into_owner(self) -> DocumentRuntimeOwner {
        match self {
            Self::Application => DocumentRuntimeOwner::Application,
            Self::Twin { twin } => DocumentRuntimeOwner::LocalTwin(crate::TwinId::new(twin)),
        }
    }
}
