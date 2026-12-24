// The panels that are one tree, as one windowed editor scene test.
//
// Entities and Prims hand their rows to `TreePanels`, which folds, searches and
// draws them. The test closes a branch and opens it again, selects a part in a row
// and reads the selection back from the scene, opens the branch around a part
// that another command selects, searches, and hides a prim from its menu.
// Negative cases: an unknown row, an act and a menu item a row does not have are
// refused, and a search without a match shows no row.
// Screenshots are saved under target/scene-tests/.
const TEST_KIND = "editor";

const ENTITIES = "entity_list";
const PRIMS = "usd_prim_tree";
const PREVIEW = 15601;
const TIMEOUT_ANSWERS = 200;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "ListOpenDocuments"], required_inputs: [] }
}

fn act(name, params) {
    wait_until(|m| {
        let result = this.window_command("act", name, params);
        if result == () { return false; }
        if result.ok != true { throw name + " failed: " + result; }
        true
    })
}

// Wait until `accept` holds for the tree of the panel.
fn tree(panel, accept, what) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            let view = this.window_command("tree", "InspectRuntimeUiTables", #{ surface: panel });
            if view == () { return false; }
            this.answers += 1;
            this.view = if view.ok == true && view.data.tables.len() == 1 { view.data.tables[0] } else { () };
            if this.view != () { this.view.visible_labels = this.view.visible_cells.map(|cells| cells[0]); }
            let ok = this.view != () && accept.call(this.view);
            if !ok && this.answers < TIMEOUT_ANSWERS { return false; }
            this.checks.push(t_true(ok, what + if ok { "" } else { ": " + this.view }));
            true
        }),
    ])
}

// The key of the shown row with this label, or a key no row has.
fn row(label) {
    let at = this.view.visible_labels.index_of(label);
    if at < 0 { "no such row" } else { this.view.visible_rows[at] }
}

fn on_row(panel, label, what, value) {
    wait_until(|m| {
        let result = this.window_command("row", "ActOnTreeRow", #{ tree: panel, row: this.row(label), act: what, value: value });
        if result == () { return false; }
        this.checks.push(t_true(result.ok == true, what + " " + label + " is accepted: " + result));
        true
    })
}

fn refused(panel, label, what, value, reason) {
    wait_until(|m| {
        let result = this.window_command("refused", "ActOnTreeRow", #{ tree: panel, row: this.row(label), act: what, value: value });
        if result == () { return false; }
        this.checks.push(t_true(result.ok != true && result.to_string().contains(reason), what + " " + label + " is refused: " + result));
        true
    })
}

fn answers(count) {
    seq([
        once(|m| { this.answers = 0; }),
        wait_until(|m| {
            if this.window_command("pause", "InspectRuntimeUiTables", #{ surface: ENTITIES }) != () { this.answers += 1; }
            this.answers >= count
        }),
    ])
}
fn hold(name, state) { act("InjectWindowInput", #{ event: #{ Key: #{ key: name, state: state } } }) }
fn key(name) { seq([hold(name, "Pressed"), hold(name, "Released")]) }
// Empty the search field, then type into it.
fn search(panel, text) {
    let steps = [
        act("TypeRuntimeUiNode", #{ surface: panel, id: "tree-search", text: "x" }),
        answers(10),
        hold("ControlLeft", "Pressed"),
        // The field reads the character of the key.
        act("InjectWindowInput", #{ event: #{ Key: #{ key: "KeyA", state: "Pressed", text: "a" } } }),
        hold("KeyA", "Released"),
        hold("ControlLeft", "Released"),
        key("Backspace"),
    ];
    if text != "" { steps.push(act("TypeRuntimeUiNode", #{ surface: panel, id: "tree-search", text: text })); }
    steps.push(answers(40));
    seq(steps)
}
fn shot(name) { act("CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/tree_panels_" + name + ".png" }) }

fn has(view, labels) { labels.all(|label| view.visible_labels.contains(label)) }
fn chosen(view, label) {
    let at = view.visible_labels.index_of(label);
    at >= 0 && view.chosen == [view.visible_rows[at]]
}

// The behaviour both panels take from the shared tree. `Rover` starts open.
fn common(panel) {
    seq([
        tree(panel, |view| has(view, ["Rover", "Body", "Lamp", "Base"]), panel + " shows the parts in their objects"),
        on_row(panel, "Rover", "toggle", ""),
        tree(panel, |view| has(view, ["Rover", "Base"]) && !view.visible_labels.contains("Body"), "a closed object hides its parts"),
        on_row(panel, "Rover", "toggle", ""),
        tree(panel, |view| has(view, ["Body"]), "and shows them again"),
        on_row(panel, "Lamp", "press", ""),
        tree(panel, |view| chosen(view, "Lamp"), "a pressed part is selected"),
        on_row(panel, "Body", "press", ""),
        tree(panel, |view| chosen(view, "Body"), "another one takes its place"),
        on_row(panel, "Lamp", "add", ""),
        tree(panel, |view| view.chosen.len() == 2, "a part is added to the selection"),
        shot(panel),
        search(panel, "lamp"),
        tree(panel, |view| view.visible_labels == ["Rover", "Lamp"] || view.visible_labels == ["Tree Panels", "Rover", "Lamp"], "a search shows the match and what it is in"),
        search(panel, "nothing is called this"),
        tree(panel, |view| view.row_count == 0 && view.empty_shown, "a search without a match says so"),
        search(panel, ""),
        tree(panel, |view| has(view, ["Rover", "Base"]), "without a search all is back"),
        refused(panel, "Nobody", "press", "", "has no row"),
        refused(panel, "Rover", "paint", "", "not something a row takes"),
        refused(panel, "Lamp", "toggle", "", "nothing to open"),
        refused(panel, "Rover", "rename", "Truck", "cannot be renamed"),
        refused(panel, "Rover", "menu", "explode", "has no `explode`"),
    ])
}

fn task(me, ctx) {
    seq([
        once(|m| { this.checks = []; }),
        wait_until(|m| query("GetReadiness").ready),
        act("FocusPanel", #{ id: ENTITIES }),
        common(ENTITIES),

        on_row(ENTITIES, "Rover", "press", ""),
        on_row(ENTITIES, "Rover", "toggle", ""),
        tree(ENTITIES, |view| !view.visible_labels.contains("Lamp"), "the object is closed again"),
        wait_until(|m| this.window_command("select", "SelectEntities", #{ entity_ids: [find_path("/TreePanels/Rover/Lamp")], intent: "Replace" }) != ()),
        tree(ENTITIES, |view| chosen(view, "Lamp"), "a part selected elsewhere opens its object"),

        wait_until(|m| {
            for d in query("ListOpenDocuments").open_documents {
                if d.kind == "usd" && d.title == "tree_panels" { this.document = d.doc_id; }
            }
            this.document != ()
        }),
        once(|m| {
            let opened = assembly_ui::open_session(PREVIEW, this.document, "@root@");
            this.checks.push(t_true(opened.ok == true, "the scene's file opens in the Editor: " + opened));
        }),
        act("FocusPanel", #{ id: PRIMS }),
        common(PRIMS),
        on_row(PRIMS, "Lamp", "menu", "invisible"),
        tree(PRIMS, |view| view.visible_cells.contains(["Lamp", "hidden"]), "the menu hides a prim and the row says so"),
        shot("hidden"),
        once(|m| { report_verdict(this.checks, "TREE PANELS", "TREE_PANELS"); }),
    ])
}
