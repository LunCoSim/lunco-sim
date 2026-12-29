//! Render-bound screenshot and offline recording capabilities.
//!
//! The API command and GPU readback implementation live here so the generic
//! workbench shell does not own capture-specific source or dependencies. Add
//! the `api` feature when the host exposes the screenshot command surface.

#[cfg(feature = "api")]
pub mod screenshot;

#[cfg(feature = "api")]
pub mod image_measure;

#[cfg(feature = "api")]
pub mod presentation;

#[cfg(feature = "api")]
pub mod camera_feed;

#[cfg(feature = "api")]
pub mod record_cameras;

#[cfg(feature = "api")]
pub mod signals;

#[cfg(feature = "api")]
mod picture_writer;
