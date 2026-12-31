// @timing presentation
// The simple interface: the scene, one button that drives a rover and leaves it,
// and one that brings every tool. The menus, the navigation panel and the camera
// status belong to the full interface only.
// Run on the open Crater Cup demo with `RunScenarioAsset`.
const TEST_SCENE = "scenes/luncosim/crater_cup.usda";
const BAR = "workbench_menu_bar";

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [],
      query_reads: ["GetReadiness", "NetworkStatus"], required_inputs: []}
}

fn shows(view, label) { shows_a(view, "button", label) }
fn shows_a(view, role, label) {
    let control = ui_labelled(view, role, label);
    control != () && control.visible
}
fn is_empty(view) { ui_visible(view).is_empty() }
fn driven() { list_entities().filter(|e| e.control_bound && is_controlled(e.id)) }
fn check_one_driven() {
    if "ui_failed" in this { return; }
    let rovers = driven();
    this.ui_check(rovers.len() == 1, "one rover is driven: " + rovers.map(|rover| rover.name));
}

fn task(me, ctx) {
    seq([
        wait_until(|m| query("GetReadiness").ready),
        ui_step("every tool", [
            ui_do("ShowSimpleInterface", #{simple: false}),
            ui_see("twin-navigation", "the navigation panel shows", |view| shows(view, "Drive")),
            ui_see(BAR, "the menus show, without the way out of the simple interface",
                |view| shows_a(view, "menu", "File") && !shows(view, "All tools")),
            ui_see("visitor", "the first steps are hidden", |view| is_empty(view)),
            ui_see("guided_hud", "the instructions show over the scene", |view| shows(view, "Pad camera")),
        ]),
        ui_step("the simple interface", [
            ui_do("ShowSimpleInterface", #{simple: true}),
            ui_see("visitor", "one button drives a rover", |view| shows(view, "Drive a rover")),
            ui_see(BAR, "the menus make place for one button",
                |view| shows(view, "All tools") && !shows_a(view, "menu", "File")),
            ui_see("twin-navigation", "the navigation panel is hidden", |view| is_empty(view)),
            ui_see("camera-status", "the camera status is hidden", |view| is_empty(view)),
            ui_see("tutorial_guidance", "the instructions are hidden", |view| is_empty(view)),
            ui_see("guided_hud", "the instructions over the scene are hidden", |view| is_empty(view)),
        ]),
        ui_step("driving", [
            ui_press_label("visitor", "Drive a rover"),
            wait_until(|m| "ui_failed" in this || !driven().is_empty()),
            once(|m| this.check_one_driven()),
            ui_press_label("visitor", "Leave the rover"),
            wait_until(|m| "ui_failed" in this || driven().is_empty()),
            ui_see("visitor", "the button drives again", |view| shows(view, "Drive a rover")),
        ]),
        ui_step("every tool again", [
            // An offer never undoes the user's choice.
            ui_press_label(BAR, "All tools"),
            ui_do("OfferSimpleInterface", #{}),
            ui_pause(30),
            ui_see(BAR, "the menus stay", |view| shows_a(view, "menu", "File") && !shows(view, "All tools")),
        ]),
        ui_finish("CRATER CUP SIMPLE INTERFACE", "CRATER_CUP_SIMPLE_INTERFACE"),
    ])
}
