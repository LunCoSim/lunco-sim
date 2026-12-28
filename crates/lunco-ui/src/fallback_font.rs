//! The font for characters that the interface font lacks.
//!
//! The bundled interface font has letters and punctuation. Symbols, such as the
//! icons in the titles of perspectives, are drawn from the font that
//! `lunco-theme` loads for egui.

use std::sync::Arc;

use bevy::prelude::*;
use bevy::text::FontCx;
use lunco_theme::fonts::FontsInstalled;
use parley::fontique::{Blob, Script};

/// The scripts whose text may hold a symbol. Text without letters is `Zyyy`.
const SCRIPTS: [&str; 4] = ["Latn", "Zyyy", "Grek", "Cyrl"];

pub(super) fn install(app: &mut App) {
    app.add_systems(
        PreUpdate,
        add_fallback_font
            .run_if(resource_exists::<FontsInstalled>.and_then(resource_exists::<FontCx>)),
    );
}

/// Bevy empties its collection of fonts when one is unloaded, so this looks
/// whether the fallback is still there.
fn add_fallback_font(
    fonts: Res<FontsInstalled>,
    mut context: ResMut<FontCx>,
    mut texts: Query<&mut TextFont>,
) {
    let Some(bytes) = &fonts.0 else {
        return;
    };
    let scripts = SCRIPTS.map(|name| name.parse::<Script>().expect("a script has four letters"));
    let collection = &mut context.bypass_change_detection().collection;
    if collection.fallback_families(scripts[0]).next().is_some() {
        return;
    }
    let families: Vec<_> = collection
        .register_fonts(Blob::new(Arc::clone(bytes) as _), None)
        .into_iter()
        .map(|(family, _)| family)
        .collect();
    if families.is_empty() {
        return;
    }
    for script in scripts {
        collection.append_fallbacks(script, families.iter().copied());
    }
    // Text that was laid out without it.
    for mut text in &mut texts {
        text.set_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_is_no_font_is_no_fallback() {
        let mut app = App::new();
        app.init_resource::<FontCx>()
            .insert_resource(FontsInstalled(Some(Arc::new(b"no font".to_vec()))));
        install(&mut app);
        app.update();
        let mut context = app.world_mut().resource_mut::<FontCx>();
        for name in SCRIPTS {
            let script: Script = name.parse().unwrap();
            assert_eq!(context.collection.fallback_families(script).count(), 0);
        }
    }
}
