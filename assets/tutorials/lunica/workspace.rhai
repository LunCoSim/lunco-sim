//! Lesson 1 — Your Workspace. Where models live, and how to find examples.
//! Coach-mark tour authored in rhai; `coach_step` (HUD prelude) draws each step,
//! `on_event` advances the `this.i` cursor. No model needed.

fn steps() {
    [
        #{ anchor: "",                         focus: (),                     title: "Find your workspace",   body: "This lesson shows where models live and where to find examples. Press Next to continue." },
        #{ anchor: "panel.lunco.workbench.twin_browser", focus: "lunco.workbench.twin_browser",   title: "Open a Twin",     body: "In the Twin panel, open a folder and select a model. A Twin contains `.mo` files and a manifest." },
        #{ anchor: "panel.lunco.workbench.twin_browser", focus: "lunco.workbench.twin_browser",   title: "Duplicate before editing", body: "Bundled demos and indexed library classes are read-only. Open a class and press Duplicate to edit to make a copy you can change." },
        #{ anchor: "",                         focus: (),                     title: "Explore examples",   body: "View → Lunica opens the Welcome panel. Curated learning paths appear when their classes are installed; browse available library examples and bundled demos there." },
        #{ anchor: "",                         focus: (),                     title: "Choose a model",   body: "Find a model you want to investigate and identify its source in the Twin panel. Finish this tour to choose your next lesson." },
    ]
}

fn on_start(me, ctx) {
    this.i = 0;
    coach_step(steps(), 0);
}

fn on_event(me, evt, ctx) {
    if tutorials::navigation(evt, ctx) { return; }
    this = tutorials::tour_event(this, evt, steps(), ctx);
}
