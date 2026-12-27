//! Native dataset provisioning runtime.
//!
//! The lightweight asset identity, source, and storage APIs live in
//! [`lunco-assets-core`]. Dataset declarations, registry state, and lifecycle
//! commands live in [`lunco-assets-datasets`]. This package owns only the
//! worker lifecycle and the command-line operations that compose the explicit
//! `lunco-assets-download` and `lunco-assets-processing` operations. Keep
//! ordinary runtime consumers on the lighter registry and transport packages;
//! add this package only at an application boundary that provisions data.

#![allow(clippy::disallowed_methods)]

#[cfg(not(target_arch = "wasm32"))]
pub mod cli_datasets;
#[cfg(not(target_arch = "wasm32"))]
pub mod cli_download;
#[cfg(not(target_arch = "wasm32"))]
pub mod cli_process;
pub mod datasets;
#[cfg(not(target_arch = "wasm32"))]
mod provision_plan;

pub mod settings;
