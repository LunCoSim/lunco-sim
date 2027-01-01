//! Drawing parts that do not move against each other as one piece: the
//! render-free vocabulary.
//!
//! The render binder owns the merging. A part keeps its entity, mesh, transform
//! and colliders; a piece is an extra entity that only draws. Hosts without a
//! renderer never make one.

use std::collections::BTreeMap;

use bevy::prelude::*;

/// What an author asks for a prim and everything below it. The nearest choice
/// above a part, its own included, is the one that counts.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Reflect)]
#[reflect(Component)]
pub enum PartMerge {
    /// Merge parts after they have been still against each other for a while.
    #[default]
    Auto,
    /// Draw every part on its own.
    Never,
    /// Merge without waiting. Parts that move still leave their piece.
    Together,
}

impl PartMerge {
    /// The USD property of `LunCoDrawAPI` that authors the choice.
    pub const PROPERTY: &str = "lunco:draw:merge";

    /// The choice that a USD token names.
    pub fn from_token(token: &str) -> Option<Self> {
        match token {
            "auto" => Some(Self::Auto),
            "never" => Some(Self::Never),
            "together" => Some(Self::Together),
            _ => None,
        }
    }
}

/// The piece that draws this part. The part has no `ViewVisibility` of its own
/// while the piece stands in for it.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct MergedInto(pub Entity);

/// A piece, with the first triangle of each part in drawing order.
#[derive(Component, Clone, Debug, Default)]
pub struct MergedPiece {
    pub parts: Vec<(usize, Entity)>,
}

impl MergedPiece {
    /// The part that a triangle of the piece belongs to.
    pub fn part_at(&self, triangle: usize) -> Option<Entity> {
        let next = self.parts.partition_point(|(first, _)| *first <= triangle);
        next.checked_sub(1).map(|index| self.parts[index].1)
    }
}

/// The viewer's choice, for this computer only.
#[derive(Resource, serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(default)]
pub struct PartMergeSettings {
    pub enabled: bool,
    /// Seconds without motion before a part is merged for the first time. Each
    /// later disturbance doubles the wait.
    pub still_seconds: f64,
    /// Edge of the cubes that split a large group, in metres, so that pieces out
    /// of view are still skipped.
    pub cell_m: f32,
    /// A part with more vertices is drawn on its own, and a piece holds at most
    /// this many.
    pub max_vertices: usize,
}

impl Default for PartMergeSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            still_seconds: 2.0,
            cell_m: 32.0,
            max_vertices: 65_536,
        }
    }
}

impl lunco_settings::SettingsSection for PartMergeSettings {
    const KEY: &'static str = "part_merging";
}

/// What the merger did in its last pass.
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq)]
pub struct PartMergeReport {
    /// Parts that pieces draw.
    pub merged_parts: usize,
    pub pieces: usize,
    /// Distinct merged meshes: pieces of equal objects share one.
    pub meshes: usize,
    /// Parts on their own, by reason.
    pub separate: BTreeMap<&'static str, usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_triangle_names_its_part() {
        let [a, b] = [1, 2].map(|n| Entity::from_raw_u32(n).unwrap());
        let piece = MergedPiece {
            parts: vec![(0, a), (12, b)],
        };
        assert_eq!(piece.part_at(0), Some(a));
        assert_eq!(piece.part_at(11), Some(a));
        assert_eq!(piece.part_at(12), Some(b));
        assert_eq!(MergedPiece::default().part_at(0), None);
    }

    #[test]
    fn only_the_three_tokens_are_a_choice() {
        assert_eq!(PartMerge::from_token("never"), Some(PartMerge::Never));
        assert_eq!(PartMerge::from_token("Never"), None);
    }
}
