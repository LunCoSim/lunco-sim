//! Which of its models a program runs, as the simulation's owner reports it to
//! the peers that follow it.

use bevy::prelude::*;
use std::collections::BTreeMap;

/// The model that runs in a program with several models.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct RunningProgramModel {
    pub model: String,
    /// A person chose it; policy may not change it.
    pub pinned: bool,
}

/// Client-only: the running model of each of the host's programs, by stable
/// identity, as the host last reported them.
#[derive(Resource, Default, Debug)]
pub struct HostProgramModels(pub BTreeMap<u64, RunningProgramModel>);
