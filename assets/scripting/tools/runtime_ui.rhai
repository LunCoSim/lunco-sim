// Generic runtime-UI action policy.
//
// Rust owns only the HUI action transport and dropdown state. Twin/scenario
// policy decides what an action means. Camera actions and those of the engine's
// own panels are shared capabilities, so this policy consumes them before
// forwarding unclaimed actions to their Twin owners through runtime.ui.action.
// Both native pointer and UI actions cross the same ordered tool dispatch
// boundary.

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
    if action == "palette.toggle" { return cmd("TogglePaletteGroup", #{ group: parameters.group }); }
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
    if !emit("runtime.ui.action", ctx) { throw "Runtime UI action could not be published"; }
    #{ ok: true, handled: true }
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
