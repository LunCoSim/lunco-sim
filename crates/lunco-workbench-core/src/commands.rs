//! Commands whose payloads address the workbench contract.
//!
//! The concrete shell owns the observers that apply these commands to its
//! layout. Keeping the payloads here lets headless adapters and network
//! synchronization carry the same typed contract without depending on the
//! egui docking implementation.

use bevy::ecs::reflect::ReflectEvent;
use bevy::prelude::Event;
use bevy::reflect::std_traits::ReflectDefault;
use lunco_core::Command;

use crate::{PanelId, TabId};

/// Request the workbench open (or focus) a multi-instance tab.
///
/// The concrete shell validates the registered kind and applies this command to its dock.
/// Domain UI crates can therefore open a tab without depending on egui-dock.
#[Command(window)]
pub struct OpenTab {
    /// The [`crate::InstancePanel::kind`] to open.
    pub kind: String,
    /// The tab's instance discriminant, typically a document id.
    pub instance: u64,
}

/// Request opening a multi-instance tab while preserving the currently
/// focused tab.
#[derive(Event, Clone, Copy, Debug)]
pub struct OpenTabPreserveFocus {
    /// The [`crate::InstancePanel::kind`] to open.
    pub kind: PanelId,
    /// The tab's instance discriminant.
    pub instance: u64,
    /// Explicit tab to restore when the caller has a more precise focus source.
    pub restore: Option<TabId>,
}

/// Request the workbench close a multi-instance tab, if open.
#[Command(window)]
pub struct CloseTab {
    /// The [`crate::InstancePanel::kind`] to close.
    pub kind: String,
    /// The tab's instance discriminant, typically a document id.
    pub instance: u64,
}

/// Open and focus a registered singleton panel, activating its preferred perspective when set.
#[Command(default, window)]
pub struct FocusPanel {
    /// The singleton panel's stable id.
    pub id: String,
}

/// Activate a registered perspective by its stable identifier.
#[Command(default, window)]
pub struct ActivatePerspective {
    /// The identifier of the perspective to activate.
    pub id: String,
}

/// Reset the concrete workbench layout to the active perspective preset.
#[Command(default, window)]
pub struct ResetWorkspaceLayout {}

/// Reset the active Twin's View dock, camera/graph windows, and surface positions.
#[Command(window)]
pub struct ResetTwinViewLayout {
    /// Exact active Twin whose saved View layout is being cleared.
    pub twin: u64,
}

/// Constrain the shell to an authored perspective, or release the constraint.
#[Command(default, window)]
pub struct SetRequiredPerspective {
    /// Raw perspective identifier, or `None` to release the constraint.
    pub id: Option<String>,
}

/// Reset the shell to its required or first registered perspective.
#[Command(default, window)]
pub struct ResetToDefaultPerspective {}

/// Show an asset in the resource window, or read it again. The window says why it
/// cannot show a missing, invalid or unsupported one.
#[Command(default, window)]
pub struct OpenAssetResource {
    /// Standard resource URI or a registered logical asset address.
    pub uri: String,
}

/// Close the resource window.
#[Command(default, window)]
pub struct CloseAssetResource {}

/// Copy the address of the asset that the resource window shows.
#[Command(default, window)]
pub struct CopyAssetAddress {}

/// Open an absolute HTTP(S) link through the shell's existing browser adapter.
#[Command(window)]
pub struct OpenWebUrl {
    /// Absolute web address. Other URI schemes are rejected.
    pub url: String,
}

/// Open quick navigation. An empty category searches every contributed destination.
#[Command(default, window)]
pub struct SearchNavigation {
    pub query: String,
    pub category: String,
}

/// Close quick navigation without going anywhere.
#[Command(default, window)]
pub struct CloseNavigation {}

/// Activate a current navigation entry after resolving its exact identity again.
#[Command(default, window)]
pub struct ActivateNavigationEntry {
    pub id: String,
}

/// Move through visited document/perspective locations; never reload a scene.
#[Command(default, window)]
pub struct NavigateHistory {
    pub forward: bool,
}

/// Reveal an exact source in a host's browser without opening or loading it.
#[Command(default, window)]
pub struct RevealNavigationSource {
    pub uri: String,
}
