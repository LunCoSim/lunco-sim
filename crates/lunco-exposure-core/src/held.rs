//! Properties a producer holds in exposure namespaces it does not project.
//!
//! A policy projection replaces a whole namespace when it prepares it. A
//! producer that only adds values to a namespace, such as a port readout or a
//! script-owned UI value, would lose them on such a replacement until its own
//! next change. [`HeldProperties`] keeps them in place: [`HeldProperties::apply`]
//! writes the current values, withdraws the ones no longer held and records
//! the exposure revision it left behind; [`HeldProperties::disturbed`] tells
//! the producer that someone else changed the registry since, so it applies
//! the same values again. Identical writes do not move the revision, so the
//! producer settles after one pass.
//!
//! A namespace that no producer presents ([`ExposureSurface::presented`])
//! becomes the holder's: it is shown while it holds a value and its
//! presentation is withdrawn after the last one. If another producer hides a
//! namespace the holder presented, that producer decides from then on.
//!
//! [`ExposureSurface::presented`]: crate::ExposureSurface::presented

use std::collections::{BTreeMap, BTreeSet};

use crate::{EngineExposures, ExposureValue};

/// The values one producer holds, keyed by namespace and property.
pub type HeldValues = BTreeMap<(String, String), ExposureValue>;

/// Bookkeeping of one producer's held properties; see the module docs.
#[derive(Debug, Default)]
pub struct HeldProperties {
    held: BTreeSet<(String, String)>,
    presented: BTreeSet<String>,
    revision: Option<u64>,
}

impl HeldProperties {
    /// Whether the registry changed since this producer last applied.
    pub fn disturbed(&self, exposures: &EngineExposures) -> bool {
        self.revision != Some(exposures.revision)
    }

    /// Write `values`, withdraw properties no longer held, and present or
    /// withdraw the namespaces this producer owns.
    pub fn apply(&mut self, exposures: &mut EngineExposures, values: &HeldValues) {
        for ((namespace, property), value) in values {
            let current = exposures.surfaces.get(namespace);
            let presented = current.is_some_and(|surface| surface.presented);
            let shown = current.is_some_and(|surface| surface.visible);
            if self.presented.contains(namespace) {
                if presented && !shown {
                    // Another producer hid it: that producer decides.
                    self.presented.remove(namespace);
                }
            } else if !presented {
                self.presented.insert(namespace.clone());
            }
            let mut writer = exposures.writer(namespace);
            if self.presented.contains(namespace) {
                writer.visible(true);
            }
            writer.property(property, value.clone());
        }
        for (namespace, property) in self.held.iter().filter(|key| !values.contains_key(*key)) {
            if exposures.surfaces.contains_key(namespace) {
                exposures.writer(namespace).remove_property(property);
            }
        }
        let holding: BTreeSet<&String> = values.keys().map(|(namespace, _)| namespace).collect();
        let released: Vec<String> = self
            .presented
            .iter()
            .filter(|namespace| !holding.contains(namespace))
            .cloned()
            .collect();
        for namespace in released {
            if exposures.surfaces.contains_key(&namespace) {
                exposures.writer(&namespace).withdraw_presentation();
            }
            self.presented.remove(&namespace);
        }
        self.held = values.keys().cloned().collect();
        self.revision = Some(exposures.revision);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ExposureSurface;

    fn held(entries: &[(&str, &str, &str)]) -> HeldValues {
        entries
            .iter()
            .map(|(namespace, property, value)| {
                (
                    ((*namespace).to_owned(), (*property).to_owned()),
                    ExposureValue::Text((*value).to_owned()),
                )
            })
            .collect()
    }

    #[test]
    fn held_values_survive_a_projection_that_replaces_their_namespace() {
        let mut exposures = EngineExposures::default();
        let mut holder = HeldProperties::default();
        let values = held(&[("panel", "label", "ready")]);
        holder.apply(&mut exposures, &values);
        assert!(!holder.disturbed(&exposures));
        assert!(
            exposures.surfaces["panel"].visible,
            "an unpresented namespace is presented"
        );

        exposures.replace_surface(
            "panel",
            ExposureSurface {
                visible: true,
                presented: true,
                ..Default::default()
            },
        );
        assert!(holder.disturbed(&exposures));
        holder.apply(&mut exposures, &values);
        assert_eq!(
            exposures.surfaces["panel"].properties.get("label"),
            Some(&ExposureValue::Text("ready".into()))
        );
        let settled = exposures.revision;
        holder.apply(&mut exposures, &values);
        assert_eq!(
            exposures.revision, settled,
            "identical values do not move the revision"
        );
    }

    #[test]
    fn a_namespace_another_producer_hides_stays_hidden() {
        let mut exposures = EngineExposures::default();
        let mut holder = HeldProperties::default();
        let values = held(&[("panel", "label", "ready")]);
        holder.apply(&mut exposures, &values);
        exposures.writer("panel").visible(false);
        holder.apply(&mut exposures, &values);
        assert!(!exposures.surfaces["panel"].visible);
    }

    #[test]
    fn releasing_every_value_withdraws_the_presentation_and_keeps_other_data() {
        let mut exposures = EngineExposures::default();
        exposures.writer("panel").property("rows", "kept");
        let mut holder = HeldProperties::default();
        holder.apply(&mut exposures, &held(&[("panel", "label", "ready")]));
        assert!(exposures.surfaces["panel"].visible);
        holder.apply(&mut exposures, &HeldValues::new());
        let surface = &exposures.surfaces["panel"];
        assert!(!surface.visible && !surface.presented);
        assert!(!surface.properties.contains_key("label"));
        assert!(surface.properties.contains_key("rows"));
    }
}
