//! The rows a surface's elements show.
//!
//! A Twin publishes the rows of a data source with `SetRuntimeUiDataSource`; an
//! engine producer publishes them as an array property of the surface's
//! namespace in [`EngineExposures`]. Tables, diagrams, menus and choices read
//! both through [`SurfaceRows`].

use super::*;
use bevy::ecs::system::SystemParam;

#[derive(SystemParam)]
pub(crate) struct SurfaceRows<'w> {
    pub(crate) forms: Res<'w, RuntimeUiForms>,
    exposures: Res<'w, EngineExposures>,
}

impl SurfaceRows<'_> {
    /// Whether any data source may have changed since the last run.
    pub(crate) fn is_changed(&self) -> bool {
        self.forms.is_changed() || self.exposures.is_changed()
    }

    /// The rows last published for a data source. A Twin's rows outlive a
    /// surface policy that replaces the namespace, so they are read first.
    pub(crate) fn get(&self, namespace: &str, source: &str) -> Option<&[ExposureValue]> {
        self.forms.published_rows(namespace, source).or_else(|| {
            match self
                .exposures
                .surfaces
                .get(namespace)?
                .properties
                .get(source)?
            {
                ExposureValue::Array(rows) => Some(rows.as_slice()),
                _ => None,
            }
        })
    }

    /// Identifies a publication of a data source. It grows with every one; a
    /// Twin's are odd and the engine's even, so one never passes for the other.
    pub(crate) fn revision(&self, namespace: &str, source: &str) -> u64 {
        if self.forms.published_rows(namespace, source).is_some() {
            2 * self.forms.data_source_revision(namespace, source) + 1
        } else {
            2 * self.exposures.property_revision(namespace, source)
        }
    }
}
