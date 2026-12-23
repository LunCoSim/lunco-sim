// Unarmed scene clicks share one semantic owner. This policy routes each click
// to an authored tool action or the generic selection command; engine
// adapters provide hit facts and validate/apply the resulting typed command.

fn on_pointer(context) {
    if context == () { return #{ ok: true, handled: false }; }

    let route = waypoint_editor::route_pointer_action(context);
    if route != () && route.handled == true { return route; }

    if context.button != "primary" { return #{ ok: true, handled: false }; }
    let replace = pointer_intent(context, "selection.replace");
    let extend = pointer_intent(context, "selection.extend");
    let remove = pointer_intent(context, "selection.remove");
    let drill = pointer_intent(context, "selection.drill");
    if !replace && !extend && !remove && !drill {
        return #{ ok: true, handled: false };
    }

    // In the simulation perspective, a plain click belongs to the avatar's
    // possessable-target resolver. Modified gestures remain explicit selection
    // intents. Editor perspective selection is entirely owned here.
    if context.scene_interaction_mode == "simulation" && replace {
        // Possession is a separate generic hit resolver. It may run only when
        // this is the sole semantic intent; an overlapping binding must have
        // one authored-policy owner instead of selecting and possessing from
        // the same physical gesture.
        if context.pointer_intents.len() != 1 {
            return #{ ok: true, handled: true, action: "intent_conflict" };
        }
        // The avatar owner supplies the exact eligible control endpoint. The
        // central policy consumes possession before any Twin activation.
        if context.possession_target_unavailable == true { throw "Possession target has no runtime identity"; }
        // In the plan view (the pivot camera) a click on a vehicle is published
        // with its control endpoint, so the Twin can select it, send it or
        // drive it on a double click (scenarios/twin_navigation.rhai). Free
        // flight keeps possession on a click.
        if context.possession_target_id != () && pivot_camera() != () {
            if !emit("scene.activate", context) { throw "Scene activation could not be published"; }
            return #{ ok: true, handled: true, action: "activate" };
        }
        if context.possession_target_id != () {
            let result = cmd("AcquireControl", #{target: context.possession_target_id, bind_camera: true});
            if result.ok != true { throw "Possession rejected: " + result.to_string(); }
            return #{ ok: true, handled: true, action: "possess" };
        }
        // Raw scene.pointer remains observational; only unclaimed simulation
        // gestures enter the Twin's live interaction policy.
        if !emit("scene.activate", context) { throw "Scene activation could not be published"; }
        return #{ ok: true, handled: true, action: "activate" };
    }

    let target = if context.target_entity_id != () {
        context.target_entity_id
    } else {
        context.hit_entity_id
    };
    if target == () { return #{ ok: true, handled: false }; }

    if drill && context.selected_entity_id == target
        && context.inspector_part_entity_id != () {
        cmd("FocusInspectorPart", #{
            entity_id: target,
            part_entity_id: context.inspector_part_entity_id,
        });
        return #{ ok: true, handled: true, action: "inspect_part" };
    }

    let intent = if remove { "Remove" } else if extend || drill { "Extend" } else { "Replace" };
    cmd("SelectEntities", #{ entity_ids: [target], intent: intent, gizmo: true });
    #{ ok: true, handled: true, action: "select" }
}

// The route policy subscribes while a move preview is armed. The viewport
// adapter coalesces samples for that document and does no pointer-context
// resolution or Rhai dispatch while the interaction is idle.
fn on_pointer_move(context) {
    waypoint_editor::on_pointer_move(context)
}

// A primary drag on the scene is a selection box, except a plain drag in the
// simulation perspective, which is published to the Twin as `scene.drag`. The viewport adapter
// delivers `start`, `move`, `end` and `cancel` past its drag threshold; it
// owns no box logic. The box uses the same semantic intents as a click:
// selection.replace, selection.extend or selection.remove. On release, every
// outermost selectable root inside the box is selected; an empty Replace box
// clears the selection.
const SELECTION_BOX = "scene_interaction.selection_box";

fn box_intent(context) {
    if pointer_intent(context, "selection.remove") { return "Remove"; }
    if pointer_intent(context, "selection.extend") { return "Extend"; }
    if pointer_intent(context, "selection.replace") { return "Replace"; }
    ()
}

fn inside_box(context, position) {
    position[0] >= context.min[0] && position[0] <= context.max[0]
        && position[1] >= context.min[1] && position[1] <= context.max[1]
}

fn on_drag(context) {
    if context == () || context.button != "primary" { return #{ ok: true, handled: false }; }
    let intent = box_intent(context);
    // In the simulation perspective a plain drag is the Twin's, like a plain
    // click (`scene.activate`): every phase is published as `scene.drag` for
    // Twin tools such as drawing a zone on the floor. Modified drags still
    // select by box.
    if context.scene_interaction_mode == "simulation" && intent == "Replace" {
        if !emit("scene.drag", context) { throw "Scene drag could not be published"; }
        return #{ ok: true, handled: true, action: "drag" };
    }
    if context.phase == "start" || context.phase == "move" {
        if intent == () { return #{ ok: true, handled: false }; }
        let rect = [context.min[0], context.min[1], context.max[0], context.max[1]];
        let drawn = cmd("SetViewportRect", #{ key: SELECTION_BOX, rect: rect });
        if cmd_refused(drawn) { throw "Selection box could not be drawn: " + drawn.error; }
        return #{ ok: true, handled: true, action: "selection_box" };
    }
    let cleared = cmd("SetViewportRect", #{ key: SELECTION_BOX, rect: [] });
    if cmd_refused(cleared) { throw "Selection box could not be cleared: " + cleared.error; }
    if context.phase != "end" || intent == () {
        return #{ ok: true, handled: true, action: "selection_box_cancelled" };
    }
    let ids = [];
    for candidate in context.candidates {
        if !candidate.nested && inside_box(context, candidate.position) {
            ids.push(candidate.entity_id);
        }
    }
    if ids.is_empty() && intent != "Replace" {
        return #{ ok: true, handled: true, action: "selection_box_empty" };
    }
    let result = cmd("SelectEntities", #{ entity_ids: ids, intent: intent, gizmo: true });
    if cmd_refused(result) { throw "Box selection rejected: " + result.error; }
    #{ ok: true, handled: true, action: "selection_box", count: ids.len() }
}
