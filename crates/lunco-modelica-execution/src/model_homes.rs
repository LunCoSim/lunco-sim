//! Which worker of the browser's pool holds each live model.
//!
//! A model's compiled artifact and its solver live in one worker, so every
//! command of an entity goes to that worker, its home. Models are spread by
//! the size of their source, which is what a compile takes time for.

use std::collections::HashMap;

use bevy::prelude::Entity;

/// The home of every live model, and the workers that can take one.
#[derive(Default)]
pub(crate) struct ModelHomes {
    homes: HashMap<Entity, Home>,
    /// Workers besides the primary that have every source root the primary has.
    replicas: Vec<usize>,
}

struct Home {
    worker: usize,
    source_bytes: usize,
}

/// Where a command that compiles a model goes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    pub(crate) worker: usize,
    /// The worker that held the model before and must forget it.
    pub(crate) left: Option<usize>,
}

impl ModelHomes {
    /// A fresh pool of `workers`: the primary and its replicas. The last of
    /// three or more stays free of models, so a Fast Run stalls none of them.
    pub(crate) fn new(workers: usize) -> Self {
        let hosts = if workers > 2 { workers - 1 } else { workers };
        Self {
            homes: HashMap::new(),
            replicas: (1..hosts).collect(),
        }
    }

    pub(crate) fn replicas(&self) -> &[usize] {
        &self.replicas
    }

    /// Give no more models to a worker that lacks a source root. The primary
    /// always takes them.
    pub(crate) fn retire_replica(&mut self, worker: usize) {
        self.replicas.retain(|replica| *replica != worker);
    }

    /// The home of an entity; the primary answers for an unknown one.
    pub(crate) fn of(&self, entity: Entity) -> usize {
        self.homes.get(&entity).map_or(0, |home| home.worker)
    }

    pub(crate) fn hosts_models(&self, worker: usize) -> bool {
        self.homes.values().any(|home| home.worker == worker)
    }

    pub(crate) fn forget(&mut self, entity: Entity) {
        self.homes.remove(&entity);
    }

    /// Place a model that is about to be compiled. It keeps its home while
    /// that worker can compile it, and otherwise goes to the worker with the
    /// least source among those that can.
    pub(crate) fn place(
        &mut self,
        entity: Entity,
        source_bytes: usize,
        can_compile: impl Fn(usize) -> bool,
    ) -> Placement {
        let takes =
            |worker: usize| worker == 0 || (self.replicas.contains(&worker) && can_compile(worker));
        let previous = self.homes.get(&entity).map(|home| home.worker);
        let worker = previous.filter(|worker| takes(*worker)).unwrap_or_else(|| {
            let load = |worker: usize| -> usize {
                self.homes
                    .iter()
                    .filter(|(other, home)| **other != entity && home.worker == worker)
                    .map(|(_, home)| home.source_bytes)
                    .sum()
            };
            std::iter::once(0)
                .chain(self.replicas.iter().copied())
                .filter(|worker| takes(*worker))
                .min_by_key(|worker| (load(*worker), *worker))
                .unwrap_or(0)
        });
        self.homes.insert(
            entity,
            Home {
                worker,
                source_bytes,
            },
        );
        Placement {
            worker,
            left: previous.filter(|previous| *previous != worker),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(index: u32) -> Entity {
        Entity::from_raw_u32(index).unwrap()
    }

    fn stays(worker: usize) -> Placement {
        Placement { worker, left: None }
    }

    #[test]
    fn models_spread_by_source_size_and_keep_their_home() {
        let mut homes = ModelHomes::new(4);
        assert_eq!(homes.place(entity(1), 900, |_| true), stays(0));
        assert_eq!(homes.place(entity(2), 100, |_| true), stays(1));
        assert_eq!(homes.place(entity(3), 200, |_| true), stays(2));
        assert_eq!(homes.place(entity(4), 50, |_| true), stays(1));
        assert_eq!(homes.place(entity(1), 900, |_| true), stays(0));
        assert_eq!(homes.of(entity(4)), 1);
        assert!(!homes.hosts_models(3), "a Fast Run keeps a free worker");
        homes.forget(entity(2));
        homes.forget(entity(4));
        assert!(!homes.hosts_models(1));
    }

    #[test]
    fn a_model_leaves_a_worker_that_can_no_longer_compile_it() {
        let mut homes = ModelHomes::new(4);
        homes.place(entity(1), 900, |_| true);
        assert_eq!(homes.place(entity(2), 100, |_| true), stays(1));
        homes.retire_replica(1);
        assert_eq!(homes.of(entity(2)), 1, "its solver is still there");
        assert_eq!(
            homes.place(entity(2), 100, |_| true),
            Placement {
                worker: 2,
                left: Some(1)
            }
        );
        assert_eq!(
            homes.place(entity(2), 100, |_| false),
            Placement {
                worker: 0,
                left: Some(2)
            }
        );
    }

    #[test]
    fn a_small_pool_uses_every_worker() {
        assert!(ModelHomes::new(1).replicas().is_empty());
        assert_eq!(ModelHomes::new(2).replicas(), [1]);
        assert_eq!(ModelHomes::new(4).replicas(), [1, 2]);
    }
}
