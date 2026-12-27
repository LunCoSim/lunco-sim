//! Modelica source-library provisioning and indexing.
//!
//! The compiler crate owns runtime source access and parsed-bundle loading.
//! This package owns the host-only work of scanning a source library and
//! building the editor index, and the native library lifecycle plugin that
//! runs it in the World which installs the Modelica engine. A web page gets its
//! library ready-made from its server, through `web_library`.

mod inventory;
#[cfg(target_arch = "wasm32")]
pub mod web_library;

#[cfg(not(target_arch = "wasm32"))]
pub mod indexer;

#[cfg(not(target_arch = "wasm32"))]
pub mod native_library;
