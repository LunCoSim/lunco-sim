// One projection transaction consumes one typed immutable fact snapshot.
// Visibility and properties are authored together and published atomically.
fn status_label(status) {
    if status == "running" { return "RUNNING"; }
    if status == "compiling" { return "COMPILING"; }
    if status == "paused" { return "PAUSED"; }
    if status == "error" { return "ERROR"; }
    if status == "idle" { return "READY"; }
    "UNAVAILABLE"
}

fn progress_owner_active(blockers, owner) {
    if blockers == () { return false; }
    for blocker in blockers {
        if blocker.owner == owner { return true; }
    }
    false
}

fn runtime_status_label(status, blockers) {
    if status == "error" { return "ERROR"; }
    if progress_owner_active(blockers, "ModelicaPreparation") || status == "compiling" {
        return "PHYSICS LOADING";
    }
    if progress_owner_active(blockers, "TerrainPreparation") { return "WAITING FOR TERRAIN"; }
    if progress_owner_active(blockers, "SceneLifecycle")
        || progress_owner_active(blockers, "SceneReferences")
        || progress_owner_active(blockers, "DocumentPreparation") {
        return "SCENE PREPARING";
    }
    if status == "unavailable" { return "SIMULATION PREPARING"; }
    status_label(status)
}

fn status_color(status) {
    if status == "running" { return "var(--ok-color)"; }
    if status == "error" { return "var(--danger-color)"; }
    if status == "paused" { return "var(--caution-color)"; }
    "var(--accent-color)"
}

// Display precision only: native physics and telemetry facts remain f64.
fn number_text(value, scale) {
    if type_of(value) != "f64" && type_of(value) != "i64" { return value.to_string(); }
    if scale == 1.0 { return value.to_float().round().to_int().to_string(); }
    ((value.to_float() * scale).round() / scale).to_string()
}

fn vector_text(value, scale) {
    if value == () || value.len != 3 { return "—"; }
    number_text(value[0], scale) + ", " + number_text(value[1], scale)
        + ", " + number_text(value[2], scale)
}

fn telemetry_text(values) {
    if values.len == 0 { return "TELEMETRY UNAVAILABLE"; }
    // Channels arrive in label order. Keep the engine number beside each
    // reading and repeat the shared heading only when a new group begins.
    let prefix = "ENGINE";
    let suffix = " THRUST";
    let text = "";
    let engines = 0;
    for value in values {
        let unit = if value.unit == () || value.unit == "" { "" } else { " " + value.unit };
        let reading = number_text(value.value, 100.0) + unit;
        let label = value.label;
        let id_length = label.len - prefix.len - suffix.len;
        let number = "";
        if id_length > 0 && label.starts_with(prefix) && label.ends_with(suffix) {
            number = label.sub_string(prefix.len, id_length);
            for ch in number.chars() {
                if ch < '0' || ch > '9' { number = ""; break; }
            }
        }
        if number != "" {
            if engines == 0 {
                if text != "" { text += "\n"; }
                text += prefix + suffix;
            }
            text += if engines % 3 == 0 { "\n" } else { "    " };
            text += number + "  " + reading;
            engines += 1;
        } else {
            engines = 0;
            if text != "" { text += "\n"; }
            text += label + "  " + reading;
        }
    }
    text
}

fn participant_text(counts) {
    if counts.len() == 0 { return "no simulation participants"; }
    let result = "";
    for label in ["RUNNING", "COMPILING", "PAUSED", "ERROR", "READY", "UNAVAILABLE"] {
        if counts[label] != () {
            if result != "" { result += " | "; }
            result += counts[label].to_string() + " " + label;
        }
    }
    result
}

fn input_value(inputs, name) {
    if inputs == () { return 0.0; }
    let value = inputs[name];
    if value == () { return 0.0; }
    value
}

fn camera_ui_properties(facts) {
    let result = #{};
    result.active_name = facts.active_name;
    result.active_label = if facts.active_name == "" { "No active camera" } else { facts.active_label };
    // The avatar view also names what the avatar controls.
    let driven = facts.driven ?? "";
    if driven != "" && facts.active_label == "Avatar" { result.active_label += " (" + driven + ")"; }
    // The HTML surface and the generic dropdown renderer consume the same
    // authored dimensions. A Twin can replace these values in its policy.
    result.dropdown_width = "380px";
    result.dropdown_max_height = "420px";
    let items = [];
    for camera in facts.cameras {
        items.push(#{
            key: camera.name,
            label: camera.label,
            action: "camera.select.path." + camera.name,
            group: camera.group,
        });
    }
    if facts.director_available {
        items.push(#{
            key: "__director__",
            label: "Follow scene camera",
            action: "camera.resume.director",
            group: "Scene views",
        });
    }
    items.push(#{key:"__image_settings__",label:"Image controls…",action:"camera.image.settings",group:"Image controls"});
    let groups=[];
    for item in items {if !groups.contains(item.group){groups.push(item.group);}}
    let grouped=[];
    for group in groups {for item in items {if item.group==group{grouped.push(item);}}}
    result.camera_items = grouped;
    result
}

fn angular_speed_text(value) {
    if value == () || value.len != 3 { return "—"; }
    let squared = 0.0;
    for component in value { squared += component*component; }
    number_text(sqrt(squared), 1000.0) + " rad/s"
}

fn angle_text(value, positive, negative) {
    number_text(abs(value), 100000.0) + "° " + if value < 0.0 { negative } else { positive }
}

fn runtime_ui_should_be_visible(surface_id, available, visibility_mode, control_owner) {
    if surface_id == "camera-status" { return true; }
    if !available { return false; }
    if visibility_mode == "always" { return true; }
    if visibility_mode == "possessed" { return control_owner == "local"; }
    false
}

fn coordinate_properties(coordinates, world_position) {
    if coordinates == () {
        return #{position: "COORDINATES UNAVAILABLE", height: "—", height_value: "—",
            height_reference: "DATUM UNAVAILABLE", coordinate_frame: "FRAME UNAVAILABLE"};
    }
    if coordinates.system == "world" {
        return #{position: vector_text(world_position, 100.0) + " m", height: "—",
            height_value: number_text(world_position[1], 10.0), height_reference: "world Y = 0",
            coordinate_frame: "WORLD · metres"};
    }
    let body = if coordinates.body == 301 { "MOON" } else { "BODY " + coordinates.body };
    #{position: angle_text(coordinates.latitude_deg, "N", "S") + "  ·  "
        + angle_text(coordinates.longitude_deg, "E", "W"),
      height: number_text(coordinates.height_m, 10.0) + " m · mean sphere",
      height_value: number_text(coordinates.height_m, 10.0), height_reference: "mean sphere",
      coordinate_frame: body + " · " + coordinates.system + " · east positive"}
}

fn runtime_ui_surface(facts) {
    let ui_owner = runtime_context.scope == "application"
        && runtime_context.cycle == "ui"
        && runtime_context.phase == "preparation"
        && runtime_context.clock == "application";
    let presentation = runtime_context.scope == "application"
        && runtime_context.cycle == "presentation"
        && (runtime_context.phase == "initialization" || runtime_context.phase == "event")
        && runtime_context.clock == "presentation";
    if !ui_owner && !(presentation && facts.surface_id == "camera-status") {
        throw "runtime.ui.surface requires Application/Ui/Preparation or camera Application/Presentation initialization/event context";
    }
    let visible = runtime_ui_should_be_visible(
        facts.surface_id, facts.available, facts.visibility_mode, facts.control_owner
    );
    if facts.surface_id == "camera-status" {
        return #{ visible: visible, properties: camera_ui_properties(facts) };
    }
    let result = #{};
    result.vehicle = facts.label;
    result.status = if facts.available { status_label(facts.status) } else { "WAITING" };
    result.status_color = if facts.available { status_color(facts.status) } else { "var(--muted-color)" };
    result.runtime_status = runtime_status_label(facts.status, facts.simulation_progress);
    result.owner = facts.control_owner;
    result.speed = vector_text(facts.velocity, 100.0) + " m/s";
    let coordinates = coordinate_properties(facts.coordinates, facts.position);
    result.position = coordinates.position;
    result.height = coordinates.height;
    result.altitude = coordinates.height_value;
    result.height_reference = coordinates.height_reference;
    result.coordinate_frame = coordinates.coordinate_frame;
    result.angular_velocity = angular_speed_text(facts.angular_velocity);
    result.telemetry_summary = telemetry_text(facts.telemetry);
    // The raw status histogram is derived from the same participant snapshot.
    // Formatting never needs to clone the participants' complete port maps.
    let statuses = facts.participant_status_counts;
    let participant_counts = #{};
    for status in statuses.keys() {
        let label = status_label(status);
        participant_counts[label] = if participant_counts[label] == () {
            statuses[status]
        } else {
            participant_counts[label] + statuses[status]
        };
    }
    result.simulation_summary = participant_text(participant_counts);
    result.scope = if facts.scope == () || facts.scope == "" { "NO PROGRAM SCOPE" } else { facts.scope };
    let programs = if facts.programs == () { [] } else { facts.programs };
    result.program_count = programs.len().to_string() + " PROGRAMS";
    result.program_empty_display = programs.len() == 0;
    let program_active = programs.len() > 0
        && input_value(facts.inputs, "program_active") > 0.5;
    result.program_label = if programs.len() == 0 {
        "PROGRAM UNAVAILABLE"
    } else if program_active {
        "AUTOPILOT ON"
    } else {
        "AUTOPILOT OFF"
    };
    result.program_color = if programs.len() == 0 {
        "var(--muted-color)"
    } else if program_active {
        "var(--ok-color)"
    } else {
        "var(--accent-color)"
    };
    let items = [];
    for index in 0..programs.len() {
        let program = programs[index];
        let source = if program.source == () || program.source == "" {
            program.implementation_source
        } else {
            program.source
        };
        items.push(#{
            key: program.path,
            path: program.path,
            source: source,
            status: program.status,
            // Paths are the canonical program identity. Indexes are only a
            // presentation order and must not select a different program
            // after a live edit reorders the collection.
            select_action: "program.select.path." + program.path,
            edit_action: "program.edit.path." + program.path,
        });
    }
    result.programs = items;
    result.current_program = if items.len() > 0 { items[0].path } else { "" };
    result.current_source = if items.len() > 0 { items[0].source } else { "" };
    #{ visible: visible, properties: result }
}
