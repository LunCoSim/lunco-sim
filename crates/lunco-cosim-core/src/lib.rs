//! Backend-neutral co-simulation contracts.
//!
//! This package contains the data and control state shared by simulation
//! participants, APIs, networking, and authored-domain adapters. The Avian
//! port tables, physics systems, and full wiring scheduler are supplied by
//! [`lunco-cosim`], while presentation adapters consume the same contracts.

pub mod actuation;
pub mod binding;
pub mod commands;
pub mod component;
pub mod connection;
pub mod contract;
pub mod diagnostics;
pub mod initialization;
pub mod input_authority;
pub mod program_models;
pub mod schedule;

pub use actuation::{ForceActuator, TorqueActuator};
pub use binding::{BindingRevision, BoundConnection, ConnectionBinding};
pub use component::*;
pub use connection::{PortHolds, RealtimeSafe, SimConnection};
pub use contract::*;
pub use diagnostics::{AlgebraicLoopDiagnostic, BrokenConnection, CosimDiagnostics};
pub use input_authority::LayeredInputWriter;
pub use lunco_port_core::ports::ScalarPortMap;
pub use program_models::{HostProgramModels, RunningProgramModel};
