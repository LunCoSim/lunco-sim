//! Port readouts: a presentation consumer asks for one port's value in an
//! exposure namespace, and the application's port reader publishes it.
//!
//! The runtime UI declares a binding to a port (prim path and port name) in
//! its manifest. It cannot read ports itself, so it records one
//! [`PortReadoutRequest`] per binding here. The reader resolves the prim in the
//! active scene, reads the port through its owner once per simulation tick,
//! and writes the formatted value, with the unit from the port's metadata,
//! to `request.property` of `request.namespace`. A request it cannot satisfy is
//! recorded in [`PortReadouts::missing`] with the reason, for the consumer to
//! report against the binding that asked.

use std::collections::{BTreeMap, BTreeSet};

use bevy::prelude::*;

/// One port value to publish into an exposure namespace.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PortReadoutRequest {
    /// Exposure namespace that receives the value.
    pub namespace: String,
    /// Property name in that namespace.
    pub property: String,
    /// USD prim path of the entity that owns the port.
    pub prim: String,
    /// Port name, as `ListPorts` reports it.
    pub port: String,
    /// Fixed number of decimals; `None` prints the shortest exact form.
    pub decimals: Option<u8>,
    /// Append the unit from the port's metadata.
    pub unit: bool,
}

impl PortReadoutRequest {
    /// Format a port sample as this request asks.
    pub fn format(&self, value: f64, unit: Option<&str>) -> String {
        let number = match self.decimals {
            Some(decimals) => format!("{value:.*}", usize::from(decimals)),
            None => value.to_string(),
        };
        match unit.filter(|unit| self.unit && !unit.is_empty() && *unit != "1") {
            Some(unit) => format!("{number} {unit}"),
            None => number,
        }
    }
}

/// Requested port readouts and the ones that could not be satisfied.
#[derive(Resource, Debug, Default)]
pub struct PortReadouts {
    requests: BTreeSet<PortReadoutRequest>,
    revision: u64,
    /// Requests whose prim or port does not exist, with the reason.
    pub missing: BTreeMap<PortReadoutRequest, String>,
}

impl PortReadouts {
    /// Replace the request set. Returns whether it changed.
    pub fn set_requests(&mut self, requests: BTreeSet<PortReadoutRequest>) -> bool {
        if self.requests == requests {
            return false;
        }
        self.requests = requests;
        self.missing
            .retain(|request, _| self.requests.contains(request));
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// The current requests.
    pub fn requests(&self) -> &BTreeSet<PortReadoutRequest> {
        &self.requests
    }

    /// Changes whenever the request set changes.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(decimals: Option<u8>, unit: bool) -> PortReadoutRequest {
        PortReadoutRequest {
            namespace: "readout".into(),
            property: "x".into(),
            prim: "/World/Block".into(),
            port: "translation_x".into(),
            decimals,
            unit,
        }
    }

    #[test]
    fn a_readout_formats_decimals_and_the_port_unit() {
        assert_eq!(request(Some(2), true).format(1.5, Some("m")), "1.50 m");
        assert_eq!(request(None, true).format(1.5, Some("m")), "1.5 m");
        assert_eq!(request(Some(1), false).format(1.26, Some("m")), "1.3");
        assert_eq!(request(Some(0), true).format(3.0, Some("1")), "3");
        assert_eq!(request(None, true).format(2.0, None), "2");
    }

    #[test]
    fn replacing_requests_drops_their_missing_entries() {
        let mut readouts = PortReadouts::default();
        let first = request(None, true);
        assert!(readouts.set_requests([first.clone()].into()));
        readouts.missing.insert(first, "no prim".into());
        assert!(!readouts.set_requests(readouts.requests().clone()));
        assert!(readouts.set_requests(BTreeSet::new()));
        assert!(readouts.missing.is_empty());
    }
}
