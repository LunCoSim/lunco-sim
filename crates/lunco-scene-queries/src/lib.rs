//! Read-only scene providers shared by every runtime host.
//!
//! `QueryEntity` reports the active physics-frame identity and pose,
//! `QueryPhysicsState` reports generic body/admission/support facts,
//! `QueryArticulation` reports a jointed chain in joint coordinates, while
//! `QueryUsdPrim` and `QueryUsdPrims` read composed USD facts and optional
//! runtime topology. The multi-prim provider borrows one validated composed
//! stage for the whole request, which is the preferred path for authored
//! verification and Editor inspection. The providers are intentionally
//! separate from scene mutation commands: query implementation changes then
//! rebuild this package and its consumers without recompiling the
//! command-handler implementation.

pub mod articulation_query;
pub mod entity_query;
pub mod physics_query;
pub mod usd_prim_query;

use bevy::prelude::*;

/// Installs the read-only scene query providers.
pub struct SceneQueryPlugin;

impl Plugin for SceneQueryPlugin {
    fn build(&self, app: &mut App) {
        entity_query::register(app);
        physics_query::register(app);
        articulation_query::register(app);
        usd_prim_query::register(app);
    }
}
