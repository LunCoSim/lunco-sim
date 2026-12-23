//! Collections that build only the rows near the view.
//!
//! A collection with a `row_height` keeps every row in its host, but a row far
//! from the view is a [`RowPlaceholder`]: an empty node as tall as the row was
//! last drawn, or `row_height` before that. The scroll position and the place of
//! every row stay as they would be with all rows built. A placeholder gets its
//! template when it comes within half a view of the visible part, and a row gives
//! its nodes up a whole view away, so small movements build nothing. The row that
//! holds the keyboard focus is always kept.
//!
//! A row rarely has the height its placeholder had, so the first row in view is
//! held in place: when the rows above it grow or shrink, the area scrolls along.

use super::*;

/// How far from the visible part rows are built, in heights of the view.
const BUILD_MARGIN: f32 = 0.5;
/// How far they are given up again.
const DROP_MARGIN: f32 = 1.0;

/// Stands for a row whose template is not built.
#[derive(Component)]
pub(crate) struct RowPlaceholder;

/// What a lazily built host knows of its rows, in logical pixels.
#[derive(Component, Default)]
pub(crate) struct LazyRows {
    /// The part of the list whose rows are built, from its top.
    built: std::ops::Range<f32>,
    /// Height of the rows drawn before, by key.
    heights: HashMap<String, f32>,
    /// The first row in view and its distance from the top of the list.
    anchor: Option<(Entity, f32)>,
    /// Nothing was built and nothing above the view moved since the last frame.
    pub(crate) settled: bool,
}

/// Decides, from the top of the list down, which new rows are built at once.
pub(crate) struct RowBuilder<'a> {
    lazy: Option<&'a LazyRows>,
    expected: Option<f32>,
    top: f32,
}

impl<'a> RowBuilder<'a> {
    pub(crate) fn new(expected: Option<f32>, lazy: Option<&'a LazyRows>) -> Self {
        Self {
            lazy,
            expected,
            top: 0.0,
        }
    }

    /// The height of the placeholder that stands for the next row, `None` when
    /// the row is built.
    pub(crate) fn placeholder(&mut self, key: &str) -> Option<f32> {
        let expected = self.expected?;
        let height = self
            .lazy
            .and_then(|lazy| lazy.heights.get(key).copied())
            .unwrap_or(expected);
        let top = self.top;
        self.top += height;
        let near = self
            .lazy
            .is_some_and(|lazy| top < lazy.built.end && self.top > lazy.built.start);
        (!near).then_some(height)
    }
}

pub(crate) fn placeholder_node(height: f32) -> Node {
    Node {
        height: px(height),
        flex_shrink: 0.0,
        ..default()
    }
}

type Placed = (&'static ComputedNode, &'static UiGlobalTransform);

/// Build the rows that came near the view and give up those that left it.
#[allow(clippy::type_complexity)]
pub(crate) fn build_rows_near_view(
    mut commands: Commands,
    mut hosts: Query<(Entity, &mut LazyRows, &Children, &InheritedVisibility)>,
    mut areas: Query<(Placed, &mut ScrollPosition), With<RuntimeUiScrollArea>>,
    rows: Query<(
        &RuntimeUiCollectionRow,
        &TemplateProperties,
        Option<&InlineStyle>,
        Has<RowPlaceholder>,
        Placed,
    )>,
    placed: Query<Placed>,
    parents: Query<&ChildOf>,
    focus: Res<bevy::input_focus::InputFocus>,
) {
    for (host, mut lazy, children, visible) in &mut hosts {
        let area = parents
            .iter_ancestors(host)
            .find(|ancestor| areas.contains(*ancestor))
            .and_then(|ancestor| areas.get_mut(ancestor).ok());
        let (Some((area, mut scroll)), Ok(list), true) = (area, placed.get(host), visible.get())
        else {
            continue;
        };
        let (view, list) = (span(area), span(list));
        let page = view.end - view.start;
        if page <= 0.0 {
            continue;
        }
        let near = |span: &std::ops::Range<f32>, margin: f32| {
            span.end >= view.start - margin && span.start <= view.end + margin
        };
        let scale = area.0.inverse_scale_factor();
        let built = (view.start - page * BUILD_MARGIN - list.start) * scale
            ..(view.end + page * BUILD_MARGIN - list.start) * scale;
        if lazy.built != built {
            lazy.built = built;
        }
        let from_top = |place: &std::ops::Range<f32>| (place.start - list.start) * scale;
        let moved = lazy.anchor.map_or(0.0, |(row, before)| {
            rows.get(row)
                .map_or(0.0, |(.., place)| from_top(&span(place)) - before)
        });
        lazy.settled = moved.abs() < 0.5;
        if !lazy.settled {
            scroll.y = (scroll.y + moved).max(0.0);
        }
        lazy.anchor = children.iter().find_map(|child| {
            let place = span(rows.get(child).ok()?.4);
            (place.end > place.start && place.end > view.start).then(|| (child, from_top(&place)))
        });
        for (index, child) in children.iter().enumerate() {
            let Ok((row, properties, style, placeholder, place)) = rows.get(child) else {
                continue;
            };
            let place = span(place);
            if placeholder && near(&place, page * BUILD_MARGIN) {
                lazy.settled = false;
                commands
                    .entity(child)
                    .try_remove::<RowPlaceholder>()
                    .try_insert((Node::default(), HtmlNode(row.template.clone())));
            } else if !placeholder && place.end > place.start && !near(&place, page * DROP_MARGIN) {
                let focused = focus.get().is_some_and(|focused| {
                    focused == child || parents.iter_ancestors(focused).any(|e| e == child)
                });
                if focused {
                    continue;
                }
                let height = (place.end - place.start) * scale;
                lazy.heights.insert(row.key.clone(), height);
                // A new entity holds nothing the template left on the row.
                let mut stand_in = commands.spawn((
                    placeholder_node(height),
                    RowPlaceholder,
                    properties.clone(),
                    RuntimeUiCollectionRow {
                        host,
                        key: row.key.clone(),
                        template: row.template.clone(),
                        property_names: row.property_names.clone(),
                    },
                ));
                if let Some(style) = style {
                    stand_in.insert(style.clone());
                }
                let stand_in = stand_in.id();
                commands.entity(child).despawn();
                commands.entity(host).insert_children(index, &[stand_in]);
            }
        }
        // Keys name the selected object, so a list may show new ones forever.
        if lazy.heights.len() > 4 * children.len().max(64) {
            let shown: HashSet<&str> = children
                .iter()
                .filter_map(|child| Some(rows.get(child).ok()?.0.key.as_str()))
                .collect();
            lazy.heights.retain(|key, _| shown.contains(key.as_str()));
        }
    }
}

/// Top and bottom of a node in the window, in physical pixels.
fn span((node, transform): (&ComputedNode, &UiGlobalTransform)) -> std::ops::Range<f32> {
    let (middle, half) = (transform.translation.y, node.size().y / 2.0);
    middle - half..middle + half
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_rows_near_the_view_are_built_at_once() {
        let lazy = LazyRows {
            built: 100.0..200.0,
            heights: HashMap::from([("tall".to_owned(), 90.0)]),
            ..default()
        };
        let mut rows = RowBuilder::new(Some(30.0), Some(&lazy));
        assert_eq!(rows.placeholder("tall"), Some(90.0), "0 to 90");
        assert_eq!(rows.placeholder("a"), None, "90 to 120");
        assert_eq!(rows.placeholder("b"), None, "120 to 150");
        assert_eq!(rows.placeholder("tall"), None, "150 to 240");
        assert_eq!(rows.placeholder("c"), Some(30.0), "240 to 270");
        // Before the first layout nothing is known to be in view.
        assert_eq!(
            RowBuilder::new(Some(30.0), None).placeholder("a"),
            Some(30.0)
        );
        // A list without a row height builds every row.
        assert_eq!(RowBuilder::new(None, None).placeholder("a"), None);
    }
}
