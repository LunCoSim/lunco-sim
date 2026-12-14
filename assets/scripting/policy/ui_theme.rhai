// Application theme policy. The engine draws the bundled system stylesheet
// (assets/theme/system.css); this policy names the offered themes, the layers
// each one puts over it, and how a Twin changes colors:
//
//   <twin>/theme.css         applies under every theme
//   <twin>/theme.<id>.css    applies under theme `<id>` only, after theme.css
//
// A Twin with its own policy manifest may replace `ui.theme.select` to offer
// other themes.
fn themes() {
    [
        #{ id: "dark", label: "Dark", layers: [] },
        #{ id: "light", label: "Light", layers: ["lunco://theme/light.css"] },
    ]
}

fn select_theme(facts) {
    let offered = themes();
    // A stored name this policy does not offer resolves to the first theme.
    let selected = offered[0];
    for theme in offered {
        if theme.id == facts.preference { selected = theme; }
    }

    let stylesheets = selected.layers;
    if facts.twin != () {
        for name in ["theme.css", "theme." + selected.id + ".css"] {
            if facts.twin.stylesheets.contains(name) {
                stylesheets.push(facts.twin.root_uri + name);
            }
        }
    }

    let choices = [];
    for theme in offered {
        choices.push(#{ id: theme.id, label: theme.label });
    }
    #{ selected: selected.id, choices: choices, stylesheets: stylesheets }
}
