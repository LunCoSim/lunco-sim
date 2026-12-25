// @timing presentation
// Floating scene windows belong to one perspective, as one windowed editor
// scene test.
//
// A camera window and a graph window open in View. In Analyze neither is
// drawn, and a graph window that belongs to Analyze is. Back in View both
// return with the same source, size and position. Every window stays inside
// the scene area, so none covers a panel.
//
// The camera window is then used as a user does: its title names the camera,
// its Camera menu offers the scene cameras by vehicle and ticks the one in
// view, its Resolution menu sets the view's resolution, Image opens the image
// controls, and × releases the view and closes its controls.
//
// The negative cases: a perspective that does not exist is refused, and the
// window stays where it was; a camera cannot be shown in a view that does not
// exist.
const TEST_KIND = "editor";


fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["InspectGraphHud", "InspectWorkbench", "ListTelemetryChannels", "ReadExposures"],
       required_inputs: [] }
}

fn row(rows, key, id) {
    for item in rows { if item[key] == id { return item; } }
    ()
}

fn inside(rect, area) {
    rect[0] >= area[0] - 1.0 && rect[1] >= area[1] - 1.0
        && rect[0] + rect[2] <= area[0] + area[2] + 1.0
        && rect[1] + rect[3] <= area[1] + area[3] + 1.0
}

fn overlap(a, b) {
    a[0] < b[0] + b[2] - 1.0 && b[0] < a[0] + a[2] - 1.0
        && a[1] < b[1] + b[3] - 1.0 && b[1] < a[1] + a[3] - 1.0
}

// The nodes of `role` that are on screen and show `text`.
fn shown(nodes, role, text) {
    nodes.filter(|node| node.visible && node.role == role && node.text == text)
}

// Press a node of the camera window with the pointer; `()` while it is pending.
fn press(label) {
    let pressed = this.window_command(`press ${label}`, "PressRuntimeUiNode",
        #{ surface: `camera_view-${this.feed}`, label: label });
    if pressed == () { return (); }
    this.check(pressed.ok == true, `the pointer presses ${label} in the camera window (${pressed})`);
    pressed
}

fn same_rect(a, b) {
    for i in 0..4 { if (a[i] - b[i]).abs() > 1.0 { return false; } }
    true
}

fn on_start(me, ctx) {
    this.checks = [];
    this.step = 0;
    this.done = false;
    this.steady = ();
    this.shown = ();
    this.closing = ();
    this.clean = false;
    this.last = ();
}

// Close every scene window; true once none is left. The Twin saves its open
// windows, so another run would find them again.
fn close_all() {
    if this.closing != () {
        if this.window_command("close", this.closing.name, this.closing.params) == () { return false; }
        this.closing = ();
    }
    let cameras = this.window_command("open cameras", "InspectCameraFeeds", #{});
    if cameras == () { return false; }
    if cameras.data.views.len() > 0 {
        this.closing = #{ name: "RemoveCameraFeed", params: #{ feed: cameras.data.views[0].feed } };
        return false;
    }
    let graphs = this.window_query("open graphs", "InspectGraphHud", #{});
    if graphs == () { return false; }
    if graphs.huds.len() > 0 {
        this.closing = #{ name: "RemoveGraphHud", params: #{ hud: graphs.huds[0].hud } };
        return false;
    }
    true
}

// The window's answer to a command it must accept, or `()` while it is pending.
fn accepted(name, params) {
    let result = this.window_command(`step ${this.step}`, name, params);
    if result == () { return (); }
    if !result.ok { throw `${name}: ${result.error}`; }
    result
}

// What the window draws now, once two reads agree; `()` until then.
fn drawn() {
    if !("cameras" in this) || this.cameras == () {
        this.cameras = this.window_command("cameras", "InspectCameraHudWindows", #{});
        return ();
    }
    let graphs = this.window_query("graphs", "InspectGraphHud", #{});
    if graphs == () { return (); }
    let now = #{
        camera: row(this.cameras.data.views, "feed", this.feed),
        graph: row(graphs.huds, "hud", this.graph),
        analyze: row(graphs.huds, "hud", this.analyze),
    };
    this.cameras = ();
    let before = this.steady;
    this.steady = now;
    if before == () || before.camera.rect != now.camera.rect || before.graph.rect != now.graph.rect
        || before.analyze.rect != now.analyze.rect { return (); }
    this.steady = ();
    now
}

// Whether the window has switched to a perspective.
fn active(id) {
    if this.shown != id {
        let state = this.window_query("workbench", "InspectWorkbench", #{});
        if state != () {
            this.shown = state.active_perspective;
            this.panels = state.rendered_panels;
        }
    }
    this.shown == id
}

fn next() { this.step += 1; }

fn check(condition, label) { this.checks.push(t_true(condition, label)); }

fn finish() {
    this.done = true;
    report_verdict(this.checks, "SCENE WINDOW PERSPECTIVES", "SCENE_WINDOW_PERSPECTIVES");
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.window_overdue(2400) {
        this.check(false, `timed out in step ${this.step}: ${this.last}`);
        this.finish();
        return;
    }
    let camera = find_path("/SceneWindows/Eye");
    if this.step == 0 {
        for channel in query("ListTelemetryChannels", #{ name: "linear_speed" }).channels {
            if channel.active && channel.source != () && channel.samples.to_float() > 2.0 {
                this.signal = #{ target_gid: channel.source, signal: channel.name, caption: "Measured" };
                this.next();
                return;
            }
        }
        return;
    }
    if this.step == 1 {
        if this.accepted("ActivatePerspective", #{ id: "sandbox_view" }) != () { this.next(); }
        return;
    }
    if this.step == 2 {
        if !this.clean {
            this.clean = this.close_all();
            return;
        }
        let created = this.accepted("CreateCameraFeed", #{});
        if created == () { return; }
        this.feed = created.data.feed;
        this.next();
        return;
    }
    if this.step == 3 {
        if this.accepted("SetCameraFeed", #{ feed: this.feed, source: camera, label: "Eye",
            width: 640, height: 360 }) != () { this.next(); }
        return;
    }
    if this.step == 4 || this.step == 5 {
        let created = this.accepted("CreateGraphHud", #{});
        if created == () { return; }
        if this.step == 4 { this.graph = created.data.hud; } else { this.analyze = created.data.hud; }
        this.next();
        return;
    }
    if this.step == 6 {
        if this.accepted("SetGraphHud", #{ hud: this.graph, signals: [this.signal],
            width: 420.0, height: 280.0, x: 60.0, y: 90.0 }) != () { this.next(); }
        return;
    }
    if this.step == 7 {
        if this.accepted("SetGraphHud", #{ hud: this.analyze, signals: [this.signal],
            perspective: "analysis", width: 340.0, height: 240.0 }) != () { this.next(); }
        return;
    }
    if this.step == 8 {
        let refused = this.window_command("refused", "SetGraphHud",
            #{ hud: this.graph, perspective: "no-such-perspective" });
        if refused == () { return; }
        this.check(!refused.ok && refused.error.contains("no-such-perspective"),
            `negative case, an unknown perspective is refused (${refused.error})`);
        this.next();
        return;
    }
    if this.step == 9 {
        let now = this.drawn();
        if now == () || now.camera.rect == () || now.graph.rect == () { return; }
        this.view = now;
        let area = now.graph.viewport;
        this.check(now.graph.perspective == "sandbox_view", "a graph window belongs to View unless told otherwise");
        this.check(now.camera.perspective == "sandbox_view", "a camera window belongs to View unless told otherwise");
        this.check(now.graph.signals.len() == 1, "the graph window shows its signal");
        this.check(inside(now.camera.rect, area), `the camera window is inside the scene (${now.camera.rect}, ${area})`);
        this.check(inside(now.graph.rect, area), `the graph window is inside the scene (${now.graph.rect}, ${area})`);
        this.check(now.analyze.rect == () && !now.analyze.rendered,
            "a graph window of Analyze is not drawn in View");
        this.next();
        return;
    }
    if this.step == 10 {
        if this.accepted("ActivatePerspective", #{ id: "analysis" }) != () { this.next(); }
        return;
    }
    if this.step == 11 {
        if !this.active("analysis") { return; }
        // The panels are drawn a frame after the switch.
        if this.panels.len() < 3 { this.shown = (); return; }
        let now = this.drawn();
        if now == () || now.analyze.rect == () { return; }
        this.check(now.camera.rect == (), "the camera window of View is not drawn in Analyze");
        this.check(now.graph.rect == () && !now.graph.rendered,
            "the graph window of View is not drawn in Analyze");
        this.check(now.analyze.perspective == "analysis" && now.analyze.rendered,
            "the graph window of Analyze is drawn there");
        this.check(inside(now.analyze.rect, now.analyze.viewport),
            `it is inside the scene (${now.analyze.rect}, ${now.analyze.viewport})`);
        for panel in this.panels {
            if panel.id == "workbench::viewport" { continue; }
            let area = [panel.left, panel.top, panel.width, panel.height];
            this.check(!overlap(now.analyze.rect, area),
                `it does not cover ${panel.id} (${now.analyze.rect}, ${area})`);
        }
        this.next();
        return;
    }
    if this.step == 12 {
        if this.accepted("ActivatePerspective", #{ id: "sandbox_view" }) != () { this.next(); }
        return;
    }
    if this.step == 13 {
        if !this.active("sandbox_view") { return; }
        let now = this.drawn();
        if now == () || now.camera.rect == () || now.graph.rect == () { return; }
        this.check(same_rect(now.camera.rect, this.view.camera.rect),
            `the camera window returns in place (${now.camera.rect}, ${this.view.camera.rect})`);
        this.check(same_rect(now.graph.rect, this.view.graph.rect),
            `the graph window returns in place (${now.graph.rect}, ${this.view.graph.rect})`);
        this.check(now.graph.signals.len() == 1
                && now.graph.signals[0].signal == this.view.graph.signals[0].signal
                && now.graph.signals[0].plot == this.view.graph.signals[0].plot,
            "the graph window keeps its signal and plot");
        this.check(now.analyze.rect == (), "the graph window of Analyze is hidden again");
        this.next();
        return;
    }
    if this.step == 14 {
        let feeds = this.window_command("feeds", "InspectCameraFeeds", #{});
        if feeds == () { return; }
        this.check(row(feeds.data.views, "feed", this.feed).source == camera, "the camera window keeps its source");
        this.next();
        return;
    }
    if this.step == 15 || this.step == 16 {
        // The graph windows lie over the camera window; the pointer needs it free.
        let hud = if this.step == 15 { this.graph } else { this.analyze };
        if this.accepted("RemoveGraphHud", #{ hud: hud }) != () { this.next(); }
        return;
    }
    if this.step == 17 {
        let seen = this.window_command("camera nodes", "InspectRuntimeUiNodes",
            #{ surface: `camera_view-${this.feed}` });
        if seen == () || seen.ok != true { return; }
        let nodes = seen.data.nodes;
        if shown(nodes, "text", "Eye").len() == 0 { return; }
        this.check(shown(nodes, "menu", "Res").len() == 1, "a view of fixed resolution says so on its menu");
        this.check(seen.data.issues.len() == 0, `the camera window has no layout issue (${seen.data.issues})`);
        this.menu = 0;
        this.next();
        return;
    }
    if this.step == 18 && this.menu < 5 {
        // Camera, then the group of the scene's own cameras, then the camera.
        let seen = this.window_command(`camera menu ${this.menu}`, "InspectRuntimeUiNodes",
            #{ surface: `camera_view-${this.feed}` });
        if seen == () || seen.ok != true { return; }
        let nodes = seen.data.nodes;
        this.last = nodes.filter(|node| node.visible).map(|node| `${node.role} ${node.text}`);
        if this.menu == 0 || this.menu == 2 || this.menu == 4 {
            let label = ["Camera", "", "Scene views", "", "✓ Eye"][this.menu];
            if this.press(label) != () { this.menu += 1; }
            return;
        }
        if this.menu == 1 {
            if shown(nodes, "button", "Scene views").len() == 0 { return; }
            this.check(shown(nodes, "button", "Rover").len() == 1,
                "the Camera menu offers the cameras by vehicle");
        } else {
            if shown(nodes, "button", "✓ Eye").len() == 0 { return; }
            this.check(shown(nodes, "button", "Back").len() == 1, "a group of cameras leads back to the groups");
        }
        this.menu += 1;
        return;
    }
    if this.step == 18 {
        if this.press("Resolution") != () { this.next(); }
        return;
    }
    if this.step == 19 {
        let seen = this.window_command("resolution rows", "InspectRuntimeUiNodes",
            #{ surface: `camera_view-${this.feed}` });
        if seen == () || seen.ok != true { return; }
        this.last = seen.data.nodes.filter(|node| node.visible).map(|node| `${node.role} ${node.text}`);
        if shown(seen.data.nodes, "button", "480 × 270").len() == 0 { return; }
        this.check(shown(seen.data.nodes, "button", "✓ 640 × 360").len() == 1,
            "the menu ticks the resolution in use");
        this.next();
        return;
    }
    if this.step == 20 {
        if this.press("480 × 270") != () { this.next(); }
        return;
    }
    if this.step == 21 {
        let feeds = this.window_command("resized", "InspectCameraFeeds", #{});
        if feeds == () { return; }
        let view = row(feeds.data.views, "feed", this.feed);
        if view.width != 480 { return; }
        this.check(view.height == 270 && !view.match_window && view.source == camera,
            `the resolution chosen in the menu is the view's (${view.width} × ${view.height})`);
        this.next();
        return;
    }
    if this.step == 22 {
        if this.press("Image") != () { this.next(); }
        return;
    }
    if this.step == 23 && this.menu == 5 {
        let windows = this.window_command("controls", "InspectCameraHudWindows", #{});
        if windows == () || windows.data.image_controls == () { return; }
        this.check(true, "Image opens the image controls");
        this.menu = 6;
        return;
    }
    if this.step == 23 && this.menu == 6 {
        // `tag:ui_fit` keeps the shape of a 480 × 270 image in a window of another shape.
        let seen = this.window_command("image box", "InspectRuntimeUiNodes",
            #{ surface: `camera_view-${this.feed}` });
        if seen == () || seen.ok != true { return; }
        let image = seen.data.nodes.filter(|node| node.id == "camera-image");
        this.last = image;
        if image.len() != 1 || image[0].rect[3] < 1.0 { return; }
        let shape = image[0].rect[2] / image[0].rect[3];
        if shape < 1.7 || shape > 1.85 { return; }
        this.check(true, `the image keeps the shape of its resolution (${image[0].rect})`);
        this.menu = 7;
        return;
    }
    if this.step == 23 {
        // `fit_content`: the window is as tall as its rows, below its authored 520.
        let seen = this.window_command("controls box", "InspectRuntimeUiNodes",
            #{ surface: "camera_image_controls" });
        if seen == () || seen.ok != true { return; }
        let root = seen.data.nodes.filter(|node| node.id == "camera-image-controls");
        let rows = seen.data.nodes.filter(|node| node.id == "property-rows");
        this.last = root + rows;
        if root.len() != 1 || rows.len() != 1 || rows[0].rect[3] < 1.0 { return; }
        let window = root[0].rect;
        let held = rows[0].rect;
        let below = window[1] + window[3] - (held[1] + held[3]);
        if window[3] >= 519.0 || below < 0.0 || below > 24.0 { return; }
        this.check(true, `the image controls are as tall as their rows (${window}, ${held})`);
        this.next();
        return;
    }
    if this.step == 24 {
        if this.accepted("EditPropertyRow", #{ panel: "camera_image_controls",
            row: `view-${this.feed}//mode`, value: "depth" }) != () { this.next(); }
        return;
    }
    if this.step == 25 {
        let feeds = this.window_command("depth", "InspectCameraFeeds", #{});
        if feeds == () { return; }
        if row(feeds.data.views, "feed", this.feed).effects.mode != "Depth" { return; }
        this.check(true, "the image controls change the image of their view");
        this.next();
        return;
    }
    if this.step == 26 {
        let refused = this.window_command("no view", "ShowCameraInView", #{ feed: 9999, camera: camera });
        if refused == () { return; }
        this.check(!refused.ok && refused.error.contains("no camera view 9999"),
            `negative case, a camera is not shown in a view that does not exist (${refused.error})`);
        this.next();
        return;
    }
    if this.step == 27 {
        if this.press("×") != () { this.next(); }
        return;
    }
    if this.step == 28 {
        let windows = this.window_command("closed", "InspectCameraHudWindows", #{});
        if windows == () { return; }
        if row(windows.data.views, "feed", this.feed) != () { return; }
        if windows.data.image_controls != () { return; }
        this.check(true, "× releases the view and closes its image controls");
        this.next();
        return;
    }
    if this.close_all() { this.finish(); }
}
