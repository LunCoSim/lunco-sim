//! Elements that show only while a published value has one of their values.
//!
//! `tag:ui_show="state=ready|failed"` reads the property `state` of the
//! surface's namespace, or of the row the element is part of. `!=` reverses
//! the test, `busy` alone means `busy=true` and `!busy` means `busy=false`.
//! An element whose property is not published stays hidden.

use super::*;

/// The condition of one element.
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShowWhen {
    property: String,
    values: Vec<String>,
    reversed: bool,
}

impl ShowWhen {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let (property, values, reversed) = if let Some((name, values)) = text.split_once("!=") {
            (name, values, true)
        } else if let Some((name, values)) = text.split_once('=') {
            (name, values, false)
        } else if let Some(name) = text.strip_prefix('!') {
            (name, "false", false)
        } else {
            (text, "true", false)
        };
        let property = property.trim();
        let valid = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
        if property.is_empty() || !property.chars().all(valid) {
            return Err(format!(
                "`{text}` is not a condition such as `state=ready|failed`, `state!=idle`, `busy` or `!busy`"
            ));
        }
        Ok(Self {
            property: property.to_owned(),
            values: values.split('|').map(|v| v.trim().to_owned()).collect(),
            reversed,
        })
    }

    pub(crate) fn holds(&self, value: Option<&str>) -> bool {
        value.is_some_and(|value| self.values.iter().any(|v| v == value) != self.reversed)
    }
}

/// Read `ui_show` and hide the elements whose condition does not hold.
pub(crate) fn apply_show_when(
    mut commands: Commands,
    exposures: Res<EngineExposures>,
    roots: Query<&RuntimeUiSurface>,
    parents: Query<&ChildOf>,
    rows: Query<&TemplateProperties, With<RuntimeUiCollectionRow>>,
    changed: Query<(Entity, &Tags, Has<ShowWhen>), Changed<Tags>>,
    changed_owners: Query<(), Or<(Changed<TemplateProperties>, Changed<RuntimeUiSurface>)>>,
    mut elements: Query<(Entity, &ShowWhen, Option<&mut InlineStyle>)>,
    mut diagnostics: ResMut<RuntimeUiDiagnostics>,
    mut added: Local<Vec<(Entity, ShowWhen)>>,
) {
    let surface_of = |entity| {
        std::iter::once(entity)
            .chain(parents.iter_ancestors(entity))
            .find_map(|entity| roots.get(entity).ok())
    };
    for (entity, tags, known) in &changed {
        let Some(text) = tags.tags().get("ui_show") else {
            if known {
                commands.entity(entity).try_remove::<ShowWhen>();
            }
            continue;
        };
        match ShowWhen::parse(text) {
            Ok(condition) => {
                added.push((entity, condition.clone()));
                commands.entity(entity).try_insert(condition);
            }
            Err(reason) => {
                if let Some(surface) = surface_of(entity) {
                    diagnostics.report(RuntimeUiDiagnostic {
                        surface: surface.layout_id.clone(),
                        kind: RuntimeUiDiagnosticKind::ControlInvalid,
                        file: surface.source.clone(),
                        subject: format!("ui_show {text}"),
                        reason,
                    });
                }
            }
        }
    }
    let shows = |entity: Entity, condition: &ShowWhen| {
        let field = std::iter::once(entity)
            .chain(parents.iter_ancestors(entity))
            .find_map(|entity| rows.get(entity).ok())
            .and_then(|fields| fields.get(&condition.property));
        if let Some(value) = field {
            return condition.holds(Some(value));
        }
        let value = surface_of(entity)
            .and_then(|surface| exposures.surfaces.get(&surface.namespace))
            .and_then(|exposure| exposure.properties.get(&condition.property))
            .and_then(ExposureValue::scalar_render);
        condition.holds(value.as_deref())
    };
    // A new element is settled in the update that built it, so it never
    // flashes; its component arrives after this system.
    for (entity, condition) in added.drain(..) {
        let shown = shows(entity, &condition);
        commands
            .entity(entity)
            .queue_silenced(move |mut entity: EntityWorldMut| {
                if let Some(mut style) = entity.get_mut::<InlineStyle>() {
                    set_shown(&mut style, shown);
                } else {
                    let mut style = InlineStyle::default();
                    set_shown(&mut style, shown);
                    entity.insert(style);
                }
            });
    }
    if !exposures.is_changed() && changed_owners.is_empty() {
        return;
    }
    for (entity, condition, style) in &mut elements {
        let Some(mut style) = style else { continue };
        let shown = shows(entity, condition);
        if (style.bypass_change_detection().get("display") != Some("none")) != shown {
            set_shown(&mut style, shown);
        }
    }
}

/// Write the inline `display`, which wins over the stylesheet. Showing names
/// `flex`, the layout of every element: a CSS property that nothing sets any
/// more keeps its last value.
fn set_shown(style: &mut InlineStyle, shown: bool) {
    style.set("display", if shown { "flex" } else { "none" });
}

#[cfg(test)]
mod tests {
    use super::ShowWhen;

    #[test]
    fn conditions_compare_published_values() {
        let holds = |text: &str, value| ShowWhen::parse(text).unwrap().holds(value);
        assert!(holds("state=ready|failed", Some("failed")));
        assert!(!holds("state=ready|failed", Some("idle")));
        assert!(holds("state != idle", Some("ready")));
        assert!(!holds("state!=idle|off", Some("off")));
        assert!(holds("busy", Some("true")));
        assert!(!holds("busy", Some("false")));
        assert!(holds("!busy", Some("false")));
        assert!(holds("count!=0", Some("3")));
        for text in ["state=a", "state!=a", "busy", "!busy"] {
            assert!(!holds(text, None), "{text}: nothing is published");
        }
        for text in ["", "!", "=a", "two words", "{missing}"] {
            assert!(ShowWhen::parse(text).is_err(), "{text}");
        }
    }
}
