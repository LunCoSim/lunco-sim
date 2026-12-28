//! A configuration directory that cannot be written is tried once per change,
//! not once per frame.

use bevy::prelude::*;
use lunco_settings::{AppSettingsExt, SettingsSection, settings_path};
use serde::{Deserialize, Serialize};

#[derive(Resource, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Volume {
    level: u32,
}

impl SettingsSection for Volume {
    const KEY: &'static str = "volume";
}

#[test]
fn a_failed_write_waits_for_the_next_change() {
    lunco_settings::isolate_config_dir_for_tests("write-failure");
    let path = settings_path();
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir_all(&path);
    // A directory in the file's place makes the write fail.
    std::fs::create_dir_all(&path).unwrap();

    let mut app = App::new();
    app.register_settings_section::<Volume>();
    app.world_mut().resource_mut::<Volume>().level = 1;
    app.update();

    std::fs::remove_dir_all(&path).unwrap();
    app.update();
    app.update();
    assert!(
        !path.exists(),
        "an unchanged document must not be tried again"
    );

    app.world_mut().resource_mut::<Volume>().level = 2;
    app.update();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"level\": 2"), "{text}");
}
