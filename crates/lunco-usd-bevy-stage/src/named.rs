//! Compact, immutable name tables of a composed prim.

use std::collections::HashSet;
use std::sync::Arc;

/// Values by name, sorted once when they are collected.
///
/// A stage has thousands of prims with a few names each. A sorted slice has no
/// empty slots, and an absent table costs two words.
#[derive(Clone, Debug)]
pub(crate) struct Named<V>(Box<[(Arc<str>, V)]>);

impl<V> Named<V> {
    pub(crate) fn get(&self, name: &str) -> Option<&V> {
        let index = self.0.binary_search_by(|(kept, _)| (**kept).cmp(name));
        index.ok().map(|index| &self.0[index].1)
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|(name, _)| &**name)
    }
}

impl<V> FromIterator<(Arc<str>, V)> for Named<V> {
    /// A stage lists a property of a malformed schema name twice, with the same
    /// value: the first is kept.
    fn from_iter<I: IntoIterator<Item = (Arc<str>, V)>>(entries: I) -> Self {
        let mut entries: Vec<_> = entries.into_iter().collect();
        entries.sort_by(|(left, _), (right, _)| left.cmp(right));
        entries.dedup_by(|(later, _), (kept, _)| later == kept);
        Self(entries.into_boxed_slice())
    }
}

/// The attribute, type and schema names of one stage. Every prim repeats them,
/// so the plan keeps each distinct name once.
#[derive(Default)]
pub(crate) struct Names(HashSet<Arc<str>>);

impl Names {
    pub(crate) fn share(&mut self, name: &str) -> Arc<str> {
        if let Some(kept) = self.0.get(name) {
            return kept.clone();
        }
        let kept: Arc<str> = name.into();
        self.0.insert(kept.clone());
        kept
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_finds_exactly_the_names_it_was_given() {
        let mut names = Names::default();
        let table: Named<usize> = ["visibility", "extent", "purpose", "points"]
            .into_iter()
            .enumerate()
            .map(|(index, name)| (names.share(name), index))
            .collect();
        assert_eq!(table.get("visibility"), Some(&0));
        assert_eq!(table.get("points"), Some(&3));
        assert!(table.contains("extent"));
        assert!(!table.contains("ext") && !table.contains("extents") && !table.contains(""));
        assert!(
            table
                .names()
                .eq(["extent", "points", "purpose", "visibility"])
        );
        assert!(Named::<usize>::from_iter([]).get("points").is_none());
        let twice: Named<usize> = [("b".into(), 1), ("a".into(), 2), ("b".into(), 3)]
            .into_iter()
            .collect();
        assert!(twice.names().eq(["a", "b"]) && twice.get("b") == Some(&1));
    }

    #[test]
    fn equal_names_share_one_text() {
        let mut names = Names::default();
        let first = names.share("xformOp:translate");
        assert!(Arc::ptr_eq(&first, &names.share("xformOp:translate")));
    }
}
