// Select product-owned resources by their manifest group and key.
fn select_startup_assets(datasets) {
    // DejaVu Sans supplies the UI's arrow, math and symbol glyphs; packaged
    // builds already ship it, so this only fetches it for a source checkout.
    let startup = #{
        celestial: ["earth", "moon", "stars"],
        fonts: ["dejavu_sans"],
    };
    let selected = [];
    for dataset in datasets {
        if dataset.scope == "engine" && startup.contains(dataset.group)
            && startup[dataset.group].contains(dataset.key) {
            selected.push(dataset.id);
        }
    }
    selected
}
