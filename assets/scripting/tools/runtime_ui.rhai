// Generic runtime-UI action policy.
//
// Rust owns only the HUI action transport and dropdown state. Twin/scenario
// policy decides what an action means. Camera actions and those of the engine's
// own panels are shared capabilities, so this policy consumes them before
// forwarding unclaimed actions to their Twin owners through runtime.ui.action.
// Both native pointer and UI actions cross the same ordered tool dispatch
// boundary.
//
// Return the result of the command an action issues: the action then ends with
// that command's outcome, and the user is told why it failed.

// An item of the Display menu of the Signals panel. Its key is the setting and
// the value the item gives it, as "digits:6".
fn signals_display(key) {
    let at = key.index_of(":");
    if at < 0 { throw "the Display menu has no item " + key; }
    let setting = key.sub_string(0, at);
    let value = key.sub_string(at + 1);
    if setting == "preview" { return cmd("SetTelemetryDisplay", #{ show_preview: value == "true" }); }
    if setting == "archived" { return cmd("SetTelemetryDisplay", #{ show_archived: value == "true" }); }
    if setting == "generated" { return cmd("SetTelemetryDisplay", #{ show_generated_names: value == "true" }); }
    if setting == "digits" { return cmd("SetTelemetryDisplay", #{ significant_digits: parse_int(value) }); }
    if setting == "zero" { return cmd("SetTelemetryDisplay", #{ zero_threshold: parse_float(value) }); }
    throw "the Display menu has no item " + key;
}

fn on_action(ctx) {
    if ctx == () || ctx.action == () || ctx.action == "" {
        return #{ ok: true, handled: false };
    }
    let action = ctx.action;
    let parameters = if ctx.parameters == () { #{} } else { ctx.parameters };
    if action == "request_required" {
        let result = assets::request_required(parameters.scope);
        if result.ok == false { throw result.error; }
        return result;
    }
    if action.starts_with("connections.") { return connections_action(action.sub_string(12), parameters); }
    if action == "source_editor.save" {
        return cmd("SaveSourceTab", #{ tab: parse_int(parameters.tab), update: parameters.update == "true" });
    }
    if action == "behaviour.run" { return cmd("RunBehaviourDraft", #{ doc_id: parse_int(parameters.document) }); }
    if action == "behaviour.revert" { return cmd("RevertBehaviourDraft", #{ doc_id: parse_int(parameters.document) }); }
    if action == "behaviour.apply" { return cmd("ApplyBehaviourSource", #{ doc_id: parse_int(parameters.document) }); }
    if action == "behaviour.open" {
        // The key of a row holds the line and column; line 0 means none.
        let place = parameters.key.split(".");
        if place[1] == "0" { return #{ ok: true, handled: true }; }
        let line = parse_int(place[1]);
        let column = parse_int(place[2]);
        return cmd("SelectRuntimeUiCode", #{ surface: "rhai_editor", id: "rhai-editor-text", line: line, column: column, end_line: line, end_column: column });
    }
    if action == "console.run" { return cmd("RunRhaiConsole", #{}); }
    if action == "console.clear_answers" { return cmd("ClearRhaiConsole", #{}); }
    if action == "edit_code" {
        return cmd("EditRuntimeUiCode", #{ surface: parameters.surface, id: parameters.id, command: parameters.command });
    }
    if action == "plot.options" { return cmd("ShowPlotOptions", #{ plot: parse_int(parameters.plot) }); }
    if action == "plot.options_close" { return cmd("ShowPlotOptions", #{}); }
    if action == "plot.log" { return cmd("ConfigureLinePlot", #{ plot: parse_int(parameters.plot), log_y: parameters.on == "true" }); }
    if action == "signals.menu" { return cmd("ActOnTreeRow", #{ tree: "telemetry_browser", row: parameters.row, act: "menu", value: parameters.item }); }
    if action == "signals.telemetry_on" { return cmd("ControlTelemetry", #{ enabled: true }); }
    if action == "signals.display" { return signals_display(parameters.key); }
    if action == "guidance.card" { return cmd("ActOnGuidedHudCard", #{ card: parameters.card, act: parameters.act }); }
    if action == "guidance.press" { return cmd("ActOnGuidedHudCard", #{ card: parameters.card, act: "press", action: parameters.item }); }
    if action == "graph_hud.options" { return cmd("ShowPlotOptions", #{ hud: parse_int(parameters.hud) }); }
    if action == "graph_hud.add" { return cmd("CreateGraphHud", #{ here: true }); }
    if action == "graph_hud.close" { return cmd("RemoveGraphHud", #{ hud: parse_int(parameters.hud) }); }
    if action.starts_with("camera_view.") { return camera_view_action(action, parameters); }
    if action.starts_with("modelica_diagram.") { return modelica_diagram_action(action.sub_string(17), parameters); }
    if action == "request" {
        return assets::request(parameters.id);
    }
    if action == "process" { return assets::bake(parameters.id); }
    if action == "reload_asset_scene" {return cmd("RestartScene",#{});}
    if action == "rebuild" { return assets::rebuild(parameters.id); }
    if action == "dataset_details" {return cmd("ToggleDatasetDetails",#{id:parameters.id});}
    if action == "open_web_url" { return cmd("OpenWebUrl",#{url:parameters.url}); }
    if action == "cancel" {
        return assets::cancel(parameters.id);
    }
    if action == "dismiss" {
        let scope = if parameters.scope == () { "" } else { parameters.scope };
        return cmd("DismissDatasetProvisioning", #{ scope: scope });
    }
    if action == "command_deck.request" {
        return cmd("AcquireControl", #{ target: parse_int(parameters.target), bind_camera: true });
    }
    if action == "command_deck.release" {
        return cmd("ReleaseControlSource", #{ source: parse_int(parameters.avatar) });
    }
    if action == "console.clear" { return cmd("ClearConsole", #{}); }
    if action == "console.copy" { return cmd("CopyConsole", #{}); }
    if action == "modelica_workspace.show" { return cmd("ShowActiveModel", #{}); }
    if action == "modelica_workspace.new" { return cmd("CreateNewScratchModel", #{}); }
    if action == "modelica_workspace.open" { return cmd("ShowOpenFilePicker", #{}); }
    if action == "modelica_workspace.learn" { return cmd("FocusPanel", #{ id: "modelica_welcome" }); }
    if action == "welcome.press" { return cmd("PressWelcomeRow", #{ row: parameters.row }); }
    if action == "welcome.folder" { return cmd("ShowOpenFolderPicker", #{}); }
    if action == "row.toggle" { return cmd("ToggleRuntimeUiRow", #{ list: parameters.list, row: parameters.row }); }
    if action == "sysml.select" { return cmd("SelectSysmlRequirement", #{ requirement: parameters.key }); }
    if action == "sysml.run" { return cmd("RunSysmlTests", #{ tests: parameters.tests }); }
    if action == "sysml.stop" { return cmd("StopSysmlTests", #{}); }
    if action == "sysml.problem" { return cmd("OpenSysmlProblem", #{ problem: parse_int(parameters.key) }); }
    if action == "twin.choose" { return cmd("OpenTwin", #{ path: "" }); }
    if action == "twin.view" { return cmd("SetBrowserSection", #{ id: parameters.key }); }
    if action == "twin.menu" {
        if parameters.key == "find" { return cmd("SearchNavigation", #{ query: "", category: "Twin" }); }
        return cmd("OpenTwin", #{ path: if parameters.key == "open" { "" } else { parameters.key } });
    }
    if action == "tree.act" {
        let value = switch parameters.act { "menu" => parameters.key, "rename" => parameters.value, _ => "" };
        return cmd("ActOnTreeRow", #{ tree: parameters.tree, row: parameters.row, act: parameters.act, value: value });
    }
    if action == "spawn.choose" {
        // A press on the chosen object stops placing it.
        return cmd("ChooseSpawnable", #{ entry: if parameters.chosen == "true" { "" } else { parameters.entry } });
    }
    if action == "spawn.drag" { return cmd("ChooseSpawnable", #{ entry: parameters.entry }); }
    if action == "spawn.cancel" { return cmd("ChooseSpawnable", #{ entry: "" }); }
    if action == "programs.choose" {
        // A press on the chosen program stops attaching it.
        return cmd("ChooseProgram", #{ source: if parameters.chosen == "true" { "" } else { parameters.source } });
    }
    if action == "programs.drag" { return cmd("DragProgram", #{ source: parameters.source }); }
    if action == "programs.cancel" { return cmd("ChooseProgram", #{ source: "" }); }
    if action == "tools.brush" { return cmd("SetTerrainBrush", #{ tool: parameters.key }); }
    if action == "tools.size" {
        let size = #{};
        size[parameters.setting] = parameters.value;
        return cmd("SetTerrainBrush", size);
    }
    if action == "tools.script" { return cmd("ArmScriptTool", #{ tool: parameters.key }); }
    if action == "cinematic.add_camera" { return cmd("AddCameraHere", #{}); }
    if action == "cinematic.paths" { return cmd("ShowCameraPaths", #{ show: parameters.value }); }
    if action == "cinematic.play" { return cmd("CameraPathTransport", #{ playing: parameters.playing != "true" }); }
    if action == "cinematic.restart" { return cmd("CameraPathTransport", #{ playing: true, seek_secs: parse_float(parameters.start) }); }
    if action == "cinematic.edit" {
        let edit = #{};
        edit[parameters.setting] = parameters.value;
        return cmd("CameraPathTransport", edit);
    }
    if action == "palette.clear" { return cmd("ClearPaletteFilter", #{}); }
    if action == "palette.add" { return cmd("AddLibraryComponent", #{ class: parameters.component }); }
    if action == "palette.drag" { return cmd("DragLibraryComponent", #{ class: parameters.component }); }
    if action == "diagnostics.clear" { return cmd("ClearModelicaDiagnostics", #{}); }
    if action == "diagnostics.copy" { return cmd("CopyModelicaDiagnostics", #{}); }
    if action == "diagnostics.open" {
        // A row key is the entry's number, a dot and the line of its text.
        return cmd("GoToModelicaDiagnostic", #{ entry: parse_int(parameters.key.split(".")[0]) });
    }
    if action == "twin_settings.edit" {
        // The field's text is exact; `value` is a float for a number.
        return cmd("EditTwinSetting", #{ key: parameters.setting, value: parameters.fields[parameters.field] });
    }
    if action == "twin_settings.reset" || (action == "twin_settings.choose" && parameters.key == "inherit") {
        return cmd("ResetTwinSetting", #{ key: parameters.setting });
    }
    if action == "twin_settings.choose" {
        return cmd("EditTwinSetting", #{ key: parameters.setting, value: parameters.key });
    }
    if action.starts_with("environment.") { return environment_action(action, parameters); }
    // A row of the Inspector. The form's text keeps every digit.
    if action == "dialog.answer" { return cmd("AnswerModal", #{ button: parameters.button }); }
    if action == "navigation.open" { return cmd("ActivateNavigationEntry", #{ id: parameters.key }); }
    if action == "navigation.close" { return cmd("CloseNavigation", #{}); }
    if action == "resource.reload" { return cmd("OpenAssetResource", #{ uri: parameters.uri }); }
    if action == "resource.copy" { return cmd("CopyAssetAddress", #{}); }
    if action == "resource.close" { return cmd("CloseAssetResource", #{}); }
    if action == "dialog.dismiss" { return cmd("CloseModal", #{}); }
    if action == "property.edit" { return cmd("EditPropertyRow", #{ panel: parameters.panel, row: parameters.row, value: parameters.fields[parameters.row] }); }
    if action == "property.press" { return cmd("EditPropertyRow", #{ panel: parameters.panel, row: parameters.row, value: "" }); }
    if action == "keybindings.edit" { return cmd("EditKeybinding", #{ target: parameters.target }); }
    if action == "keybindings.recorded" {
        return cmd("EditKeybinding", #{ target: parameters.target, keys: parameters.value });
    }
    if action == "keybindings.save" { return cmd("SaveKeybinding", #{ editor: parameters.editor }); }
    if action == "keybindings.unbind" { return cmd("UnbindKeybinding", #{ target: parameters.target }); }
    if action == "keybindings.restore_default" {
        return cmd("RestoreDefaultKeybinding", #{ target: parameters.target });
    }
    if action == "keybindings.add_parameter" { return cmd("AddKeybindingParameter", #{}); }
    if action == "keybindings.remove_parameter" {
        return cmd("RemoveKeybindingParameter", #{ parameter: parameters.parameter });
    }
    if action == "keybindings.parameter_type" {
        return cmd("SetKeybindingParameterType", #{ parameter: parameters.parameter, kind: parameters.key });
    }
    if handle_camera_ui_action(action) {
        return #{ ok: true, handled: true };
    }
    // Only a Twin's surface can mean an action this policy does not know.
    if ctx.application { throw "This button has an unknown action: " + action; }
    if !emit("runtime.ui.action", ctx) { throw "Runtime UI action could not be published"; }
    #{ ok: true, handled: true }
}

// A press in a camera view window or in the image controls.
fn camera_view_action(action, parameters) {
    if action == "camera_view.add" { return cmd("AddCameraView", #{}); }
    if action == "camera_view.image_close" { return cmd("CloseCameraImageSettings", #{}); }
    let feed = parse_int(parameters.feed);
    if action == "camera_view.close" { return cmd("RemoveCameraFeed", #{ feed: feed }); }
    if action == "camera_view.image" { return cmd("ShowCameraImageSettings", #{ feed: feed }); }
    if action == "camera_view.source" {
        return cmd("ShowCameraInView", #{ feed: feed, camera: parse_int(parameters.key) });
    }
    if action == "camera_view.resolution" {
        if parameters.key == "match" {
            return cmd("SetCameraFeedResolution", #{ feed: feed, match_window: true });
        }
        let size = parameters.key.split("x");
        return cmd("SetCameraFeedResolution", #{
            feed: feed, match_window: false, width: parse_int(size[0]), height: parse_int(size[1]),
        });
    }
    throw `unknown camera view action ${action}`;
}

// An edit in the Environment panel. `setting` names a field of the command.
fn environment_action(action, parameters) {
    let edit = #{};
    if parameters.setting != () { edit[parameters.setting] = parameters.value; }
    if action == "environment.light" {
        // The panel shows angles in degrees.
        if parameters.setting == "sun_yaw" || parameters.setting == "sun_pitch" {
            edit[parameters.setting] = parameters.value.to_radians();
        }
        return cmd("SetEnvironmentLight", edit);
    }
    if action == "environment.animation" { return cmd("ControlAnimation", edit); }
    if action == "environment.play" { return cmd("ControlAnimation", #{ playing: parameters.playing != "true" }); }
    if action == "environment.rewind" { return cmd("ControlAnimation", #{ seek_secs: parse_float(parameters.start) }); }
    if action == "environment.overlay" {
        // A safe slope is never steeper than a cliff.
        if parameters.setting == "safe_deg" { edit.safe_deg = min(parameters.value, parse_float(parameters.fields.cliff_deg)); }
        if parameters.setting == "cliff_deg" { edit.safe_deg = min(parameters.value, parse_float(parameters.fields.safe_deg)); }
        return cmd("SetTerrainOverlay", edit);
    }
    if action == "environment.pattern" { return cmd("EditObstacleField", #{ field: "pattern", value: parameters.key }); }
    if action == "environment.regenerate" { return cmd("EditObstacleField", #{ field: "seed", value: parameters.seed }); }
    if action == "environment.reseed" {
        // The last digits of a seed fit a script's whole number.
        let digits = parameters.seed;
        if digits.len() > 9 { digits = digits.sub_string(digits.len() - 9); }
        let seed = (parse_int(digits) * 1103515245 + 12345) % 2147483648;
        return cmd("EditObstacleField", #{ field: "seed", value: seed.to_string() });
    }
    // The field's text is exact; `value` is a float for a number.
    if action == "environment.obstacles" {
        return cmd("EditObstacleField", #{ field: parameters.setting, value: parameters.fields[parameters.setting] });
    }
    throw "Unknown Environment panel action: " + action;
}

// The Connections panel. Its diagram and buttons carry the id of the view they
// belong to, so an action of a view that is gone is refused by its command.
fn connections_action(action, parameters) {
    if action == "source" { return cmd("SetConnectionSource", #{ active_scene: parameters.source == "scene" }); }
    if action == "properties" { return cmd("FocusPanel", #{ id: "sandbox_inspector" }); }
    if action == "save" { return cmd("SaveDocument", #{ doc_id: parse_int(parameters.document) }); }
    if action == "undo" { return cmd("UndoDocument", #{ doc_id: parse_int(parameters.document) }); }
    if action == "redo" { return cmd("RedoDocument", #{ doc_id: parse_int(parameters.document) }); }
    if action == "edit_source" {
        cmd("OpenUsdSourceDocument", #{ source: parameters.uri });
        return cmd("SetConnectionSource", #{ active_scene: false });
    }
    let view_id = parse_int(parameters.view_id);
    if action == "mode" { return cmd("SetConnectionWorkspace", #{ view_id: view_id, presentation: parameters.mode }); }
    if action == "inspector" { return cmd("SetConnectionWorkspace", #{ view_id: view_id, inspector: parameters.open == "true" }); }
    if action == "arrange" { return cmd("ArrangeConnectionDiagram", #{ view_id: view_id }); }
    if action == "enter" { return cmd("NavigateConnectionDiagram", #{ view_id: view_id, scope: parameters.scope, back: false }); }
    if action == "open" { return cmd("OpenConnectionNode", #{ view_id: view_id, key: parameters.node }); }
    if action == "select" {
        let request = #{ view_id: view_id, nodes: parameters.nodes, wires: parameters.wires };
        if parameters.port != () { request.port = parameters.port; }
        return cmd("SelectConnectionElements", request);
    }
    if action == "change" {
        if parameters.edit == "move" { return cmd("MoveConnectionNodes", #{ view_id: view_id, nodes: parameters.nodes }); }
        if parameters.edit == "connect" { return cmd("ConnectConnectionPorts", #{ view_id: view_id, from: parameters.from, to: parameters.to }); }
        return cmd("DeleteConnectionElements", #{ view_id: view_id, nodes: parameters.nodes, wires: parameters.wires });
    }
    // The buttons and the context menus share these.
    let chosen = if action == "menu" { parameters.key } else { action };
    if chosen == "fit" { return cmd("FrameConnectionDiagram", #{ view_id: view_id }); }
    if chosen == "back" { return cmd("NavigateConnectionDiagram", #{ view_id: view_id, back: true }); }
    if chosen == "focus" { return cmd("FrameConnectionDiagram", #{ view_id: view_id, key: parameters.node }); }
    if chosen == "open" { return cmd("OpenConnectionNode", #{ view_id: view_id, key: parameters.node }); }
    throw "unknown Connections action `" + action + "`";
}

// The diagram of a Modelica class. Edits go to its source; an edit of a tab that
// is no longer shown is refused by its command. A menu key may carry its
// argument after a colon.
fn modelica_diagram_action(action, parameters) {
    let document = parse_int(parameters.document);
    if action == "input" {
        return cmd("SetModelInput", #{ doc_id: document, name: parameters.name, value: parameters.value });
    }
    let chosen = if action == "menu" { parameters.key } else { action };
    if chosen == "fit" { return cmd("FitCanvas", #{ doc_id: document }); }
    if chosen == "zoom" { return cmd("SetZoom", #{ doc_id: document, zoom: 1.0 }); }
    let view_id = parse_int(parameters.view_id);
    if action == "wires" { return cmd("ShowModelicaDiagramWires", #{ view_id: view_id, shown: parameters.shown == "true" }); }
    if action == "select" {
        return cmd("SelectModelicaDiagramElements", #{ view_id: view_id, nodes: parameters.nodes, wires: parameters.wires });
    }
    if chosen == "open" { return cmd("OpenModelicaDiagramNode", #{ view_id: view_id, key: parameters.node }); }
    if action == "change" {
        let edit = parameters.edit;
        if edit == "move" { return cmd("MoveModelicaDiagramNodes", #{ view_id: view_id, nodes: parameters.nodes }); }
        if edit == "resize" {
            return cmd("ResizeModelicaDiagramNode", #{
                view_id: view_id, key: parameters.node, x: parameters.x, y: parameters.y,
                width: parameters.width, height: parameters.height,
            });
        }
        if edit == "connect" {
            return cmd("ConnectModelicaDiagramPorts", #{
                view_id: view_id, from: parameters.from, to: parameters.to, points: parameters.points,
            });
        }
        if edit == "bend" {
            return cmd("BendModelicaDiagramWire", #{ view_id: view_id, wire: parameters.wire, points: parameters.points });
        }
        return cmd("DeleteModelicaDiagramElements", #{ view_id: view_id, nodes: parameters.nodes, wires: parameters.wires });
    }
    if action != "menu" { throw "unknown diagram action `" + action + "`"; }

    let colon = chosen.index_of(":");
    let argument = if colon < 0 { "" } else { chosen.sub_string(colon + 1) };
    if colon >= 0 { chosen = chosen.sub_string(0, colon); }
    if chosen == "add" || chosen == "plot" {
        let request = #{ view_id: view_id, x: parse_float(parameters.x), y: parse_float(parameters.y) };
        if chosen == "plot" {
            request.signal = argument;
            return cmd("AddModelicaDiagramPlot", request);
        }
        request.class = argument;
        return cmd("AddModelicaDiagramNode", request);
    }
    if chosen == "bind" { return cmd("BindModelicaDiagramPlot", #{ view_id: view_id, key: parameters.node, signal: argument }); }
    if chosen == "delete" {
        let request = #{ view_id: view_id, nodes: [], wires: [] };
        if parameters.node != () { request.nodes.push(parameters.node); }
        if parameters.wire != () { request.wires.push(parameters.wire); }
        return cmd("DeleteModelicaDiagramElements", request);
    }
    if chosen == "bend.add" || chosen == "bend.remove" {
        return cmd("EditModelicaDiagramBend", #{
            view_id: view_id, wire: parameters.wire, x: parse_float(parameters.x), y: parse_float(parameters.y),
            remove: chosen == "bend.remove",
        });
    }
    if chosen == "reverse" { return cmd("ReverseModelicaDiagramWire", #{ view_id: view_id, wire: parameters.wire }); }
    let style = #{ view_id: view_id, wire: parameters.wire };
    if chosen == "color" { style.color = argument; }
    else if chosen == "thickness" { style.thickness = parse_float(argument); }
    else if chosen == "smooth" { style.smooth = argument == "true"; }
    else { throw "unknown diagram command `" + chosen + "`"; }
    return cmd("StyleModelicaDiagramWire", style);
}
