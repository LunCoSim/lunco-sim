// A viewed scene has one avatar: its own, or a supplied one that is never
// written to the document. One scene has an avatar and one does not.
// SaveAs writes an ignored test artifact and leaves the input scene untouched.
const TEST_KIND = "editor";
const AVATAR = "/World/Avatar";
// Saving gives the document another file name, so the test runner must have
// found the scene by its first name before that.
const SAVE_AFTER_S = 10.0;

fn simulation_dependencies(me, params) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["SceneCameraAudit", "SyncUsdDocument"], required_inputs: [] }
}

fn on_start(me, params) {
    this.done = false;
    this.saved = false;
    this.started = clock_snapshot().wall_elapsed_s;
    this.doc = query("QueryUsdPrim", #{ path: "/World" }).doc_id;
    this.expected_path = if find_path(AVATAR) < 0 { () } else { AVATAR };
    this.before = query("SyncUsdDocument", #{ doc_id: this.doc });
}

fn on_tick(me, params) {
    if this.done { return; }
    let waited = clock_snapshot().wall_elapsed_s - this.started;
    let audit = this.window_query("audit", "SceneCameraAudit", #{});
    if audit == () && waited < 30.0 { return; }
    let avatars = [];
    if audit != () && audit.candidates != () {
        for camera in audit.candidates {
            if camera.local_avatar && camera.avatar { avatars.push(camera); }
        }
    }
    if avatars.len() != 1 && waited < 30.0 { return; }
    let checks = [t_true(avatars.len() == 1, "the viewed scene has exactly one local avatar: " + avatars.len())];
    if avatars.len() == 1 {
        checks.push(t_true(avatars[0].usd_path == this.expected_path,
            "avatar provisioning preserves authored identity or supplies a transient rig"));
    }
    if this.before == () || this.before.layers == () {
        checks.push(t_true(false, "the exact scene document snapshot is available"));
    } else {
        if !this.saved {
            if waited < SAVE_AFTER_S { return; }
            let saved = cmd("SaveAsDocument", #{ doc_id: this.doc,
                path: "target/scene-tests/scene_avatar_saved.usda" });
            if saved.ok {
                this.saved = true;
                return;
            }
            checks.push(t_true(false, "the exact scene document can be saved"));
        }
        let after = query("SyncUsdDocument", #{ doc_id: this.doc });
        checks.push(t_true(after != () && after.layers != ()
            && after.layers.root.source == this.before.layers.root.source
            && after.layers.runtime.source == this.before.layers.runtime.source
            && after.layers.view.source == this.before.layers.view.source,
            "avatar provisioning and saving preserve all authored document layers"));
    }
    this.done = true;
    report_verdict(checks, "SCENE AVATAR PRESENCE", "SCENE_AVATAR_PRESENCE");
}
