//! Shared semantic input bindings.
//!
//! This package owns the user-editable keymap and its projection into Bevy's
//! semantic [`leafwing_input_manager`] map. Vessel actuation remains in
//! `lunco-controller`; UI, help, and authored scenario consumers depend on this
//! small input contract instead of pulling the controller's simulation adapter. The
//! application supplies the authored defaults at runtime; this crate contains
//! no repository-relative asset path or compiled product keymap.

use bevy::prelude::*;
use leafwing_input_manager::prelude::InputMap;
use lunco_control_core::UserIntent;
use lunco_core::AppSceneExt;
use lunco_settings::{AppSettingsExt, SettingsSection};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
mod command_bindings;
pub use command_bindings::*;

const DEFAULT_LOOK_BUTTON: &str = "Right";

fn default_look_button() -> String {
    DEFAULT_LOOK_BUTTON.into()
}

/// One exact pointer chord in the shared input configuration.
#[derive(Reflect, Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct PointerBinding {
    /// Physical button spelling, such as `Left`, `Right`, or `Middle`.
    pub button: String,
    /// Whether Alt must be held.
    #[serde(default)]
    pub alt: bool,
    /// Whether Shift must be held.
    #[serde(default)]
    pub shift: bool,
    /// Whether Control must be held.
    #[serde(default)]
    pub ctrl: bool,
}

impl PointerBinding {
    /// Check whether this binding matches one physical pointer chord.
    pub fn matches(&self, button: &str, alt: bool, shift: bool, ctrl: bool) -> bool {
        self.alt == alt
            && self.shift == shift
            && self.ctrl == ctrl
            && pointer_button_matches(&self.button, button)
    }
}

fn pointer_button_matches(configured: &str, event: &str) -> bool {
    let configured = configured.trim().to_ascii_lowercase();
    let event = event.trim().to_ascii_lowercase();
    match event.as_str() {
        "primary" => configured == "left" || configured == "primary",
        "secondary" => configured == "right" || configured == "secondary",
        "middle" => configured == "middle",
        _ => configured == event,
    }
}

#[derive(Deserialize)]
struct InputBindingsDocument {
    #[serde(default)]
    command_bindings: BTreeMap<String, CommandKeyBinding>,
    #[serde(default)]
    #[serde(rename = "kind")]
    _kind: Option<String>,
    #[serde(flatten)]
    bindings: BTreeMap<String, Vec<KeyCode>>,
    #[serde(default = "default_look_button")]
    look_button: String,
    #[serde(default)]
    pan_button: Option<String>,
    #[serde(default)]
    pointer_bindings: BTreeMap<String, Vec<PointerBinding>>,
    #[serde(default)]
    key_chords: BTreeMap<String, Vec<Vec<KeyCode>>>,
}

/// Resolved user input settings shared by avatar control, UI help, authored
/// scenarios, input injection, and authored pointer tools.
///
/// The application supplies defaults from its authored input document through
/// [`Self::overridden_by`]. An omitted look button uses the documented
/// schema default, while an explicit value overrides the authored default. This
/// contract crate deliberately contains no asset path or compiled product keymap.
#[derive(Resource, Reflect, Serialize, Deserialize, Clone, PartialEq, Debug)]
#[reflect(Resource)]
pub struct InputBindingsSettings {
    /// Stable shortcut id to a typed command invocation.
    #[serde(default)]
    pub command_bindings: BTreeMap<String, CommandKeyBinding>,
    /// Semantic intent name to Bevy key names.
    #[serde(flatten)]
    pub bindings: BTreeMap<String, Vec<KeyCode>>,
    /// Pointer button override activating the semantic look intent. When
    /// omitted, the authored default is used; before it loads, the schema
    /// default is `Right`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look_button: Option<String>,
    /// Pointer button activating the semantic pan intent. Omitted leaves pan
    /// unbound unless the authored default names one. It must differ from the
    /// look button.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan_button: Option<String>,
    /// Physical pointer chords mapped to authored semantic intent names.
    #[serde(default)]
    pub pointer_bindings: BTreeMap<String, Vec<PointerBinding>>,
    /// Alternative simultaneous-key chords for semantic actions. Longer chords
    /// take precedence through the input manager's standard clash resolution.
    #[serde(default)]
    pub key_chords: BTreeMap<String, Vec<Vec<KeyCode>>>,
}

impl Default for InputBindingsSettings {
    fn default() -> Self {
        Self {
            command_bindings: BTreeMap::new(),
            bindings: BTreeMap::new(),
            look_button: None,
            pan_button: None,
            pointer_bindings: BTreeMap::new(),
            key_chords: BTreeMap::new(),
        }
    }
}

impl SettingsSection for InputBindingsSettings {
    const KEY: &'static str = "input_bindings";

    fn validate_section(&self) -> Result<(), String> {
        for keys in self
            .bindings
            .values()
            .chain(self.key_chords.values().flatten())
            .chain(self.command_bindings.values().map(|binding| &binding.keys))
        {
            command_bindings::refuse_system_key(keys)?;
        }
        let mut chords = std::collections::BTreeSet::new();
        for (id, binding) in &self.command_bindings {
            if id.trim().is_empty() || binding.command.trim().is_empty() {
                return Err("Command shortcut id and command are required".into());
            }
            let chord = normalized_chord(&binding.keys);
            if chord.len() != binding.keys.len() {
                return Err(format!("Shortcut {id} repeats a key or modifier"));
            }
            if !chord.is_empty() && !chords.insert(chord) {
                return Err(format!("Shortcut {id} duplicates another command chord"));
            }
            if !binding.keys.is_empty() {
                let chord = normalized_chord(&binding.keys);
                if self
                    .bindings
                    .values()
                    .flatten()
                    .any(|key| normalized_chord(&[*key]) == chord)
                    || self
                        .key_chords
                        .values()
                        .flatten()
                        .any(|keys| normalized_chord(keys) == chord)
                {
                    return Err(format!(
                        "Command shortcut {id} shares its chord with an intent in the same profile"
                    ));
                }
            }
            let mut names = std::collections::BTreeSet::new();
            for argument in &binding.arguments {
                if argument.name.trim().is_empty() || !names.insert(&argument.name) {
                    return Err(format!("Shortcut {id} has an empty or duplicate parameter"));
                }
                if matches!(argument.value, CommandBindingValue::Float(value) if !value.is_finite())
                {
                    return Err(format!("Shortcut {id} has a non-finite parameter"));
                }
            }
        }
        if let Some(button) = &self.look_button
            && parse_look_button(button).is_none()
        {
            return Err(format!("invalid look_button '{button}'"));
        }
        if let Some(button) = &self.pan_button
            && parse_look_button(button).is_none()
        {
            return Err(format!("invalid pan_button '{button}'"));
        }
        if let Some(pan) = self.pan_button()
            && self.look_button() == Some(pan)
        {
            return Err(format!(
                "pan_button '{pan:?}' must differ from look_button; set both in the same profile"
            ));
        }
        for intent in self.bindings.keys().chain(self.key_chords.keys()) {
            if lunco_control_core::parse_user_intent(intent).is_none() {
                return Err(format!("unknown input intent '{intent}'"));
            }
        }
        for chords in self.key_chords.values() {
            for chord in chords {
                if chord.len() < 2
                    || chord.iter().collect::<std::collections::HashSet<_>>().len() != chord.len()
                {
                    return Err("keyboard chords require at least two distinct keys".to_owned());
                }
            }
        }
        for (intent, bindings) in &self.pointer_bindings {
            if intent.trim().is_empty() {
                return Err("pointer input intent must not be empty".to_string());
            }
            for binding in bindings {
                if parse_look_button(&binding.button).is_none() {
                    return Err(format!(
                        "invalid pointer button '{}' for intent '{intent}'",
                        binding.button
                    ));
                }
            }
        }
        Ok(())
    }
}

impl InputBindingsSettings {
    /// Parse an authored input-binding document without applying it to the
    /// live settings resource.
    pub fn from_json(json: &str) -> Result<Self, String> {
        let document: InputBindingsDocument = serde_json::from_str(json)
            .map_err(|error| format!("invalid input bindings: {error}"))?;
        let settings = Self {
            command_bindings: document.command_bindings,
            bindings: document.bindings,
            look_button: Some(document.look_button),
            pan_button: document.pan_button,
            pointer_bindings: document.pointer_bindings,
            key_chords: document.key_chords,
        };
        settings.validate_section()?;
        Ok(settings)
    }

    /// Compose a partial profile over this map. Explicit empty lists unbind an
    /// intent; omitted entries inherit this map. Validation remains at admission.
    pub fn overridden_by(&self, overrides: &Self) -> Self {
        self.resolve_overrides(overrides).0
    }

    /// Build the live leafwing map from the resolved settings section.
    pub fn input_map(&self) -> Result<InputMap<UserIntent>, String> {
        let bindings = self.key_bindings()?;
        let Some(button) = self.look_button() else {
            return Err(format!("invalid look_button '{}'", self.look_button_name()));
        };
        self.validate_section()?;
        let pan_button = self.pan_button();
        let mut map = build_input_map(bindings, button, pan_button);
        for (name, chords) in &self.key_chords {
            let intent = lunco_control_core::parse_user_intent(name)
                .ok_or_else(|| format!("unknown input intent '{name}'"))?;
            for chord in chords {
                map.insert(
                    intent,
                    leafwing_input_manager::prelude::ButtonlikeChord::new(chord.iter().copied()),
                );
            }
        }
        Ok(map)
    }

    /// Build an empty map when settings are invalid. The caller must report the
    /// returned error; the empty map does not replace validation or repair the
    /// settings resource.
    pub fn input_map_or_empty(&self) -> (InputMap<UserIntent>, Option<String>) {
        match self.input_map() {
            Ok(map) => (map, None),
            Err(error) => (InputMap::default(), Some(error)),
        }
    }

    /// Return resolved key bindings for help, authored scenarios, and input
    /// injection.
    pub fn key_bindings(&self) -> Result<Vec<(UserIntent, Vec<KeyCode>)>, String> {
        self.bindings
            .iter()
            .map(|(name, keys)| {
                lunco_control_core::parse_user_intent(name)
                    .map(|intent| (intent, keys.clone()))
                    .ok_or_else(|| format!("unknown input intent '{name}'"))
            })
            .collect()
    }

    /// Resolve a compact or Bevy key spelling against the current settings.
    pub fn key_code(&self, label: &str) -> Result<Option<KeyCode>, String> {
        let needle = label.trim();
        Ok(self
            .key_bindings()?
            .into_iter()
            .flat_map(|(_, keys)| keys.into_iter())
            .chain(self.key_chords.values().flatten().flatten().copied())
            .find(|key| {
                let debug = format!("{key:?}");
                debug.eq_ignore_ascii_case(needle)
                    || key_label(std::slice::from_ref(key)).eq_ignore_ascii_case(needle)
            }))
    }

    /// Resolve an exact physical pointer chord into semantic intent names.
    pub fn pointer_intents(&self, button: &str, alt: bool, shift: bool, ctrl: bool) -> Vec<String> {
        self.pointer_bindings
            .iter()
            .filter_map(|(intent, bindings)| {
                bindings
                    .iter()
                    .any(|binding| binding.matches(button, alt, shift, ctrl))
                    .then(|| intent.clone())
            })
            .collect()
    }

    /// Return a human-readable key or pointer label for authored help copy.
    pub fn label(&self, binding: &str) -> Option<String> {
        if let Some(command) = self.command_bindings.get(binding) {
            return (!command.keys.is_empty()).then(|| shortcut_label(&command.keys));
        }
        if binding == "look_button" {
            self.look_button()?;
            return Some(format!(
                "{} mouse button",
                self.look_button_name().to_lowercase()
            ));
        }
        if binding == "pan_button" {
            let name = self.pan_button.as_deref()?;
            self.pan_button()?;
            return Some(format!("{} mouse button", name.to_lowercase()));
        }
        let mut labels = self
            .bindings
            .get(binding)
            .filter(|keys| !keys.is_empty())
            .map(|keys| vec![key_label(keys)])
            .unwrap_or_default();
        if let Some(chords) = self.key_chords.get(binding) {
            labels.extend(chords.iter().map(|chord| {
                chord
                    .iter()
                    .map(|key| key_label(std::slice::from_ref(key)))
                    .collect::<Vec<_>>()
                    .join(" + ")
            }));
        }
        (!labels.is_empty()).then(|| labels.join(" / "))
    }

    /// Resolve the display label for a semantic intent used by a vessel.
    pub fn label_for_intent(&self, intent: UserIntent) -> Result<String, String> {
        self.validate_section()?;
        Ok(self
            .label(intent.canonical_name())
            .unwrap_or_else(|| "unbound".to_owned()))
    }

    /// The pointer button that activates semantic `Look`, if any.
    pub fn look_button(&self) -> Option<MouseButton> {
        parse_look_button(self.look_button_name())
    }

    fn look_button_name(&self) -> &str {
        self.look_button.as_deref().unwrap_or(DEFAULT_LOOK_BUTTON)
    }

    /// The pointer button that activates semantic `Pan`, if one is bound.
    pub fn pan_button(&self) -> Option<MouseButton> {
        self.pan_button.as_deref().and_then(parse_look_button)
    }
}

/// Resolve a user-facing label from the one shared input-bindings resource.
pub fn resolved_input_label(settings: &InputBindingsSettings, intent: UserIntent) -> String {
    settings
        .label_for_intent(intent)
        .unwrap_or_else(|_| intent.to_string())
}

/// Read the pointer button that activates semantic `Look`.
pub fn parse_look_button(name: &str) -> Option<MouseButton> {
    match name.trim().to_ascii_lowercase().as_str() {
        "left" => Some(MouseButton::Left),
        "middle" => Some(MouseButton::Middle),
        "back" => Some(MouseButton::Back),
        "forward" => Some(MouseButton::Forward),
        "right" => Some(MouseButton::Right),
        _ => None,
    }
}

/// Compact user-facing spelling for a list of Bevy keys.
pub fn key_label(keys: &[KeyCode]) -> String {
    keys.iter()
        .map(|key| {
            let name = format!("{key:?}");
            name.strip_prefix("Key").unwrap_or(&name).to_string()
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

/// Parse input settings JSON and build its semantic input map.
pub fn input_map_from_json(json: &str) -> Result<InputMap<UserIntent>, String> {
    let settings = InputBindingsSettings::from_json(json)?;
    settings.input_map()
}

fn build_input_map(
    bindings: Vec<(UserIntent, Vec<KeyCode>)>,
    button: MouseButton,
    pan_button: Option<MouseButton>,
) -> InputMap<UserIntent> {
    use leafwing_input_manager::prelude::*;
    use lunco_control_core::UserIntent::{Look, Pan, Zoom};

    let mut input_map = InputMap::default();
    for (intent, keys) in bindings {
        for key in keys {
            input_map.insert(intent, key);
        }
    }
    input_map.insert_dual_axis(Look, DualAxislikeChord::new(button, MouseMove::default()));
    if let Some(pan_button) = pan_button {
        input_map.insert_dual_axis(
            Pan,
            DualAxislikeChord::new(pan_button, MouseMove::default()),
        );
    }
    input_map.insert_axis(Zoom, MouseScrollAxis::Y);
    input_map
}

/// Effective input map used by every controller, label and input consumer.
/// Scene overrides are composed here and never persisted as user preferences.
#[derive(Resource, Reflect, Default, Clone, Debug, PartialEq, Deref, DerefMut)]
#[reflect(Resource)]
pub struct ActiveInputBindings(pub InputBindingsSettings);

/// The admitted application keymap, before user preferences or Twin overrides.
/// The asset owner replaces this snapshot when its application document changes.
#[derive(Resource, Default, Clone, PartialEq)]
pub struct ApplicationInputBindings(pub Option<InputBindingsSettings>);

/// Optional scene-owned binding overrides, supplied by the application asset owner.
#[derive(Resource, Default, Clone, PartialEq)]
pub struct SceneInputBindings(pub Option<InputBindingsSettings>);
impl lunco_core::SceneResource for SceneInputBindings {}

/// Resolve input once before native input processing, including while paused.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct InputBindingsSet;

/// Compose the admitted application keymap under the user's settings: an
/// intent the user bound keeps the user's keys, and every other intent takes
/// the application default. Runs in each World that reads the keyboard or
/// bindings, whichever World admitted the application document or edited the
/// settings.
fn compose_application_input_bindings(
    defaults: Res<ApplicationInputBindings>,
    mut settings: ResMut<InputBindingsSettings>,
) {
    if !defaults.is_changed() && !settings.is_changed() {
        return;
    }
    if let Some(defaults) = &defaults.0 {
        let composed = defaults.overridden_by(&settings);
        settings.set_if_neq(composed);
    }
}

fn resolve_active_input_bindings(
    settings: Res<InputBindingsSettings>,
    scene: Res<SceneInputBindings>,
    mut active: ResMut<ActiveInputBindings>,
    mut conflicts: ResMut<InputBindingConflicts>,
    mut commands: Commands,
) {
    if !settings.is_changed() && !scene.is_changed() {
        return;
    }
    let (resolved, collisions) = scene.0.as_ref().map_or_else(
        || (settings.clone(), Vec::new()),
        |profile| settings.resolve_overrides(profile),
    );
    if conflicts.0 != collisions {
        report_binding_collisions("Twin binding overrides global", &collisions, &mut commands);
        conflicts.0 = collisions;
    }
    active.set_if_neq(ActiveInputBindings(resolved));
}

/// Install the settings resource and project changed settings to all live
/// semantic input surfaces.
pub struct InputBindingsPlugin;

impl Plugin for InputBindingsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<InputBindingsSettings>()
            .register_type::<InputBindingsSettings>()
            .register_settings_section::<InputBindingsSettings>()
            .init_scene_resource::<SceneInputBindings>()
            .init_resource::<ApplicationInputBindings>()
            .init_resource::<ActiveInputBindings>()
            .init_scene_resource::<InputBindingConflicts>()
            .register_type::<InputBindingConflicts>()
            .register_type::<ActiveInputBindings>()
            .add_systems(
                PreUpdate,
                (
                    compose_application_input_bindings,
                    resolve_active_input_bindings,
                    refresh_live_input_maps,
                )
                    .chain()
                    .in_set(InputBindingsSet)
                    .after(bevy::input::InputSystems)
                    .before(leafwing_input_manager::plugin::InputManagerSystem::Unify),
            );
    }
}

fn refresh_live_input_maps(
    settings: Res<ActiveInputBindings>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    focus: Option<Res<lunco_control_core::EguiFocus>>,
    retained_ui: Option<Res<lunco_control_core::RetainedUiKeyboard>>,
    mut previous_claims: Local<Vec<Vec<KeyCode>>>,
    mut maps: Query<&mut InputMap<UserIntent>>,
) {
    let in_text =
        lunco_control_core::keyboard_input_captured(focus.as_deref(), retained_ui.as_deref());
    let claims: Vec<_> = keys
        .as_ref()
        .map(|keys| {
            settings
                .command_bindings
                .values()
                .filter(|binding| {
                    (!in_text || binding.allow_in_text) && chord_matches(&binding.keys, keys)
                })
                .map(|binding| normalized_chord(&binding.keys))
                .collect()
        })
        .unwrap_or_default();
    if !settings.is_changed() && *previous_claims == claims {
        return;
    }
    *previous_claims = claims.clone();
    let mut projected = settings.0.clone();
    // A command owns its whole chord while held; its constituent keys must not
    // also actuate semantic controls in a different input consumer.
    for keys in projected.bindings.values_mut() {
        keys.retain(|key| {
            !claims.iter().any(|claim| {
                normalized_chord(&[*key])
                    .iter()
                    .all(|key| claim.contains(key))
            })
        });
    }
    for chords in projected.key_chords.values_mut() {
        chords.retain(|keys| {
            !claims
                .iter()
                .any(|claim| normalized_chord(keys).iter().all(|key| claim.contains(key)))
        });
    }
    match projected.input_map() {
        Ok(map) => {
            for mut live in &mut maps {
                *live = map.clone();
            }
        }
        Err(reason) => {
            error!("[input] refusing invalid input bindings: {reason}; clearing live input maps");
            for mut live in &mut maps {
                *live = InputMap::default();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::input::InputPlugin;
    use leafwing_input_manager::prelude::{
        ActionState, Buttonlike, DualAxislike, InputManagerPlugin, MouseMove,
    };

    fn test_bindings() -> InputBindingsSettings {
        InputBindingsSettings::from_json(
            r#"{
                "look_button": "Right",
                "forward": ["KeyW"],
                "backward": ["KeyS"],
                "left": ["KeyA"],
                "right": ["KeyD"],
                "yaw_right": ["KeyE"],
                "yaw_left": ["KeyQ"],
                "speed_boost": ["ShiftLeft", "ShiftRight"],
                "action": ["KeyF"],
                "thrust": ["Space"],
                "brake": ["Space"],
                "release": ["KeyG"],
                "switch_mode": ["KeyV"],
                "pause": ["KeyP"],
                "cancel": ["Backspace", "Escape"],
                "delete_selection": ["Delete"],
                "pointer_bindings": {
                    "route.add_point": [{"button": "Left", "alt": true}],
                    "route.context": [{"button": "Right"}]
                }
            }"#,
        )
        .expect("valid input test fixture")
    }

    #[test]
    fn configured_pointer_button_reaches_the_semantic_axis() {
        let mut app = App::new();
        app.add_plugins((
            bevy::time::TimePlugin,
            InputPlugin,
            InputManagerPlugin::<UserIntent>::default(),
        ));
        let entity = app
            .world_mut()
            .spawn((
                ActionState::<UserIntent>::default(),
                input_map_from_json(r#"{"look_button":"Middle"}"#).expect("valid pointer binding"),
            ))
            .id();

        MouseButton::Right.press(app.world_mut());
        MouseMove::default().set_axis_pair(app.world_mut(), Vec2::new(4.0, -2.0));
        app.update();
        assert_eq!(
            app.world()
                .entity(entity)
                .get::<ActionState<UserIntent>>()
                .expect("action state")
                .axis_pair(&UserIntent::Look),
            Vec2::ZERO
        );

        MouseButton::Middle.press(app.world_mut());
        MouseMove::default().set_axis_pair(app.world_mut(), Vec2::new(4.0, -2.0));
        app.update();
        assert_eq!(
            app.world()
                .entity(entity)
                .get::<ActionState<UserIntent>>()
                .expect("action state")
                .axis_pair(&UserIntent::Look),
            Vec2::new(4.0, -2.0)
        );
    }

    #[test]
    fn pan_button_drives_the_pan_axis_and_must_differ_from_look() {
        let mut app = App::new();
        app.add_plugins((
            bevy::time::TimePlugin,
            InputPlugin,
            InputManagerPlugin::<UserIntent>::default(),
        ));
        let entity = app
            .world_mut()
            .spawn((
                ActionState::<UserIntent>::default(),
                input_map_from_json(r#"{"look_button":"Middle","pan_button":"Right"}"#)
                    .expect("valid pan binding"),
            ))
            .id();
        MouseButton::Right.press(app.world_mut());
        MouseMove::default().set_axis_pair(app.world_mut(), Vec2::new(3.0, 5.0));
        app.update();
        let state = app
            .world()
            .entity(entity)
            .get::<ActionState<UserIntent>>()
            .expect("action state");
        assert_eq!(state.axis_pair(&UserIntent::Pan), Vec2::new(3.0, 5.0));
        assert_eq!(state.axis_pair(&UserIntent::Look), Vec2::ZERO);

        assert!(input_map_from_json(r#"{"look_button":"Right","pan_button":"Right"}"#).is_err());
        assert!(input_map_from_json(r#"{"pan_button":"sideways"}"#).is_err());
        // Without a pan button the pan intent stays unbound.
        let unbound =
            InputBindingsSettings::from_json(r#"{"look_button":"Middle"}"#).expect("look only");
        assert!(unbound.pan_button().is_none());
        assert!(unbound.input_map().is_ok());
    }

    #[test]
    fn no_profile_or_shortcut_can_bind_the_system_key() {
        for profile in [
            r#"{"action": ["F10"]}"#,
            r#"{"key_chords": {"pause": [["ControlLeft", "F10"]]}}"#,
            r#"{"command_bindings": {"take": {"keys": ["F10"], "command": "Ping"}}}"#,
        ] {
            let error = InputBindingsSettings::from_json(profile).unwrap_err();
            assert!(error.contains("system menu"), "{profile}: {error}");
        }
        assert!(parse_shortcut("Ctrl+F10").is_err());
    }

    #[test]
    fn invalid_pointer_binding_is_rejected() {
        assert!(parse_look_button("sideways").is_none());
        assert!(input_map_from_json(r#"{"look_button":"sideways"}"#).is_err());
    }

    #[test]
    fn keyboard_chords_are_authored_and_use_longest_match() {
        let settings = InputBindingsSettings::from_json(
            r#"{
            "pause": [], "auxiliary_2": ["KeyP"],
            "key_chords": {"pause": [["ControlLeft", "KeyP"], ["ControlRight", "KeyP"]]}
        }"#,
        )
        .expect("valid authored keyboard chords");
        assert_eq!(
            settings.label("pause").as_deref(),
            Some("ControlLeft + P / ControlRight + P")
        );
        let mut app = App::new();
        app.add_plugins((
            bevy::time::TimePlugin,
            InputPlugin,
            InputManagerPlugin::<UserIntent>::default(),
        ));
        let entity = app
            .world_mut()
            .spawn((
                ActionState::<UserIntent>::default(),
                settings.input_map().unwrap(),
            ))
            .id();
        KeyCode::KeyP.press(app.world_mut());
        app.update();
        let state = app
            .world()
            .entity(entity)
            .get::<ActionState<UserIntent>>()
            .unwrap();
        assert!(state.pressed(&UserIntent::Auxiliary2));
        assert!(!state.pressed(&UserIntent::Pause));
        KeyCode::KeyP.release(app.world_mut());
        app.update();
        KeyCode::ControlLeft.press(app.world_mut());
        KeyCode::KeyP.press(app.world_mut());
        app.update();
        let state = app
            .world()
            .entity(entity)
            .get::<ActionState<UserIntent>>()
            .unwrap();
        assert!(state.pressed(&UserIntent::Pause));
        assert!(
            !state.pressed(&UserIntent::Auxiliary2),
            "the longer chord must consume P"
        );
        assert!(InputBindingsSettings::from_json(r#"{"key_chords":{"pause":[[]]}}"#).is_err());
        assert!(
            InputBindingsSettings::from_json(r#"{"key_chords":{"pause":[["KeyP","KeyP"]]}}"#)
                .is_err()
        );
    }

    #[test]
    fn pointer_intents_are_exact_and_configurable() {
        let settings = test_bindings();
        assert_eq!(
            settings.pointer_intents("primary", true, false, false),
            vec!["route.add_point".to_string()]
        );
        assert!(
            settings
                .pointer_intents("primary", true, true, false)
                .is_empty()
        );
        assert_eq!(
            settings.pointer_intents("secondary", false, false, false),
            vec!["route.context".to_string()]
        );

        let rebound: InputBindingsSettings = serde_json::from_str(
            r#"{
                "pointer_bindings": {
                    "route.add_point": [{"button":"Middle", "ctrl":true}]
                }
            }"#,
        )
        .expect("valid pointer input override");
        assert!(
            rebound
                .pointer_intents("primary", true, false, false)
                .is_empty()
        );
        assert_eq!(
            rebound.pointer_intents("middle", false, false, true),
            vec!["route.add_point".to_string()]
        );
        rebound
            .validate_section()
            .expect("pointer input override is valid");
    }

    #[test]
    fn labels_and_persisted_overrides_follow_the_shared_keymap() {
        let settings = test_bindings();
        assert_eq!(settings.key_code("W").unwrap(), Some(KeyCode::KeyW));
        assert_eq!(settings.key_code("KeyG").unwrap(), Some(KeyCode::KeyG));
        assert_eq!(settings.key_code("not-bound").unwrap(), None);
        assert_eq!(
            resolved_input_label(&settings, UserIntent::MoveForward),
            "W"
        );
        assert_eq!(resolved_input_label(&settings, UserIntent::MoveDown), "Q");

        let rebound: InputBindingsSettings =
            serde_json::from_str(r#"{"forward":["KeyI"],"yaw_left":[]}"#)
                .expect("valid input override");
        assert!(rebound.input_map().is_ok());
        assert_eq!(rebound.key_code("KeyI").unwrap(), Some(KeyCode::KeyI));
        assert_eq!(rebound.key_code("KeyW").unwrap(), None);
        assert_eq!(resolved_input_label(&rebound, UserIntent::MoveForward), "I");
        assert_eq!(
            resolved_input_label(&rebound, UserIntent::MoveDown),
            "unbound"
        );
    }

    #[test]
    fn authored_keybindings_parse_and_build() {
        let settings = test_bindings();
        settings
            .validate_section()
            .expect("bundled keybindings must be valid");
        assert_eq!(settings.look_button.as_deref(), Some("Right"));
        assert!(settings.key_bindings().unwrap().len() >= 8);
        settings.input_map().expect("bundled map must build");
    }

    #[test]
    fn neutral_settings_accept_authored_defaults_without_masking_them() {
        let mut settings = InputBindingsSettings::default();
        assert!(settings.input_map().is_ok());
        assert_eq!(settings.look_button(), Some(MouseButton::Right));
        assert!(settings.key_bindings().unwrap().is_empty());

        settings = InputBindingsSettings::from_json(
            r#"{
                    "kind": "lunco.input-bindings.v1",
                    "look_button": "Middle",
                    "forward": ["KeyW"]
                }"#,
        )
        .expect("authored defaults are valid")
        .overridden_by(&settings);

        let resolved = settings.input_map().expect("resolved map is valid");
        assert_eq!(settings.look_button(), Some(MouseButton::Middle));
        assert!(resolved.get_buttonlike(&UserIntent::MoveForward).is_some());
    }

    #[test]
    fn invalid_override_remains_invalid_without_mutating_preferences() {
        let settings = InputBindingsSettings {
            look_button: Some(String::new()),
            ..Default::default()
        };
        let before = settings.clone();
        assert!(
            InputBindingsSettings::from_json(r#"{"look_button":"Middle","forward":["KeyW"]}"#)
                .unwrap()
                .overridden_by(&settings)
                .validate_section()
                .is_err()
        );
        assert_eq!(settings, before);
    }

    #[test]
    fn explicit_invalid_settings_are_rejected_and_clear_live_maps() {
        let mut app = App::new();
        app.add_plugins(InputBindingsPlugin);
        let entity = app
            .world_mut()
            .spawn(input_map_from_json(r#"{"forward":["KeyW"]}"#).expect("valid map"))
            .id();
        app.world_mut()
            .resource_mut::<InputBindingsSettings>()
            .look_button = Some(String::new());

        app.update();

        let live = app
            .world()
            .entity(entity)
            .get::<InputMap<UserIntent>>()
            .expect("live input map");
        assert!(live.get_buttonlike(&UserIntent::MoveForward).is_none());
        assert!(live.get_dual_axislike(&UserIntent::Look).is_none());
        assert!(
            app.world()
                .resource::<InputBindingsSettings>()
                .input_map()
                .is_err()
        );
    }

    #[test]
    fn explicit_invalid_look_button_is_rejected() {
        let settings = InputBindingsSettings {
            look_button: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(
            settings.validate_section().unwrap_err(),
            "invalid look_button ''"
        );
        assert_eq!(
            settings.input_map_or_empty().1.as_deref(),
            Some("invalid look_button ''")
        );
    }
}
