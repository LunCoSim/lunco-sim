//! Turns the graphics of a Modelica `Icon` or `Diagram` annotation into a
//! picture of an HTML diagram: [`icon_picture`].
//!
//! It depends only on Modelica's parsed annotation data, the shared theme and
//! `lunco-ui`, not on the Modelica workbench panels.

mod instance;
mod picture;
pub use instance::{IconInstance, IconOrientation, TextSubstitution};
pub use picture::icon_picture;
