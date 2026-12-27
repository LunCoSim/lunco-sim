//! Two Worlds of one process share the settings document, and the file keeps
//! what each of them changed.

use bevy::prelude::*;
use lunco_settings::{AppSettingsExt, Settings, SettingsSection};
use serde::{Deserialize, Serialize};

macro_rules! section {
    ($name:ident, $key:literal) => {
        #[derive(Resource, Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
        struct $name(u32);
        impl SettingsSection for $name {
            const KEY: &'static str = $key;
        }
    };
}
section!(WindowSection, "window_section");
section!(SimulationSection, "simulation_section");
section!(ReportedSection, "reported_section");
section!(SessionSection, "session_section");

fn world(settings: Option<Settings>) -> App {
    let mut app = App::new();
    if let Some(settings) = settings {
        app.insert_resource(settings);
    }
    app.register_settings_section::<WindowSection>()
        .register_settings_section::<SimulationSection>()
        .register_settings_section::<ReportedSection>();
    app
}

fn file() -> serde_json::Value {
    let bytes = lunco_storage::read_file_sync(&lunco_settings::settings_path()).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn changes_in_both_worlds_lose_no_section() {
    lunco_settings::isolate_config_dir_for_tests("two-worlds");
    lunco_storage::write_file_sync(
        &lunco_settings::settings_path(),
        br#"{"unregistered": {"kept": true}, "window_section": 1, "simulation_section": 1}"#,
    )
    .unwrap();

    let mut window = world(None);
    let shared = window.world().resource::<Settings>().shared();
    let mut simulation = world(Some(shared));
    simulation.follow_settings_section::<ReportedSection>();

    // The window changes a section before the simulation's first update, whose
    // startup pass still holds the loaded value.
    window.world_mut().resource_mut::<WindowSection>().0 = 2;
    window.update();
    simulation.update();
    simulation.world_mut().resource_mut::<SimulationSection>().0 = 3;
    // A change-detection edge without a new value stores nothing.
    simulation
        .world_mut()
        .resource_mut::<WindowSection>()
        .set_changed();
    simulation.update();
    assert_eq!(
        file()["simulation_section"],
        1,
        "only the window writes the file"
    );
    window.update();
    assert_eq!(file()["window_section"], 2);
    assert_eq!(file()["simulation_section"], 3);

    // An older report arriving late does not replace what the window stored.
    window.world_mut().resource_mut::<ReportedSection>().0 = 5;
    window.update();
    simulation.world_mut().resource_mut::<ReportedSection>().0 = 4;
    simulation.update();
    window.update();
    assert_eq!(file()["reported_section"], 5);

    // The host's last flush saves a change made after the window's last frame.
    simulation.world_mut().resource_mut::<SimulationSection>().0 = 6;
    simulation.update();
    window.world().resource::<Settings>().flush();
    assert_eq!(
        file(),
        serde_json::json!({
            "unregistered": {"kept": true},
            "window_section": 2,
            "simulation_section": 6,
            "reported_section": 5,
        })
    );
}

#[test]
fn a_session_value_is_not_stored_until_the_user_changes_it() {
    // This test reads the document, not the file. The configuration directory
    // belongs to the process, so a handle that writes the file would replace the
    // settings of the test above while that runs; a shared handle writes none.
    let document = || Settings::default().shared();
    let register = |settings: Settings| {
        let mut app = App::new();
        app.insert_resource(settings);
        app.register_settings_section::<SessionSection>();
        app
    };
    let set = |app: &mut App, value: u32| {
        app.world_mut().resource_mut::<SessionSection>().0 = value;
        app.update();
    };
    let hold = |app: &mut App, value: u32| {
        app.world_mut()
            .resource_mut::<Settings>()
            .hold_for_session(&SessionSection(value))
            .unwrap();
        set(app, value);
    };
    let stored = |app: &App| app.world().resource::<Settings>().raw(SessionSection::KEY);

    let mut window = register(document());
    let mut simulation = register(window.world().resource::<Settings>().shared());
    set(&mut window, 1);
    assert_eq!(stored(&window), Some(1.into()));

    // Both Worlds take the session value; neither stores it, and a copy that
    // arrives again changes nothing.
    hold(&mut simulation, 7);
    set(&mut window, 7);
    set(&mut window, 7);
    assert_eq!(stored(&window), Some(1.into()));

    // The user's own choice is stored, also when it returns to the value that
    // was held.
    set(&mut window, 8);
    assert_eq!(stored(&window), Some(8.into()));
    set(&mut window, 7);
    assert_eq!(stored(&window), Some(7.into()));

    // A new document does not list a held value as the section's default.
    let mut fresh = register(document());
    hold(&mut fresh, 7);
    assert_eq!(stored(&fresh), None);
}
