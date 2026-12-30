// Lower the authored recipe to explicit ordered native operations. Existing
// valid order is stable; a forward dependency waits for its producer.
fn compile_recipe(process) {
    let recipe = process.pipeline;
    let available = #{source:true};
    if recipe.contains("sources") {
        for id in recipe.sources.keys() { available[id] = true; }
    }
    if recipe.contains("files") {
        for id in recipe.files.keys() { available[id] = true; }
    }
    let waiting = recipe.steps;
    let operations = [];
    while !waiting.is_empty() {
        let selected = -1;
        for i in 0..waiting.len {
            let ready = available.contains(waiting[i].input);
            if waiting[i].contains("fill_from") {
                for id in waiting[i].fill_from { ready = ready && available.contains(id); }
            }
            if ready {
                selected = i;
                break;
            }
        }
        if selected < 0 { throw "Recipe has an unresolved or cyclic input dependency"; }
        let step = waiting.remove(selected);
        if available.contains(step.id) { throw "Duplicate recipe operation '" + step.id + "'"; }
        let explicit = #{};
        for key in process.keys() {
            if !["kind", "output", "output_root", "pipeline"].contains(key) {
                explicit[key] = process[key];
            }
        }
        for key in step.keys() { explicit[key] = step[key]; }
        operations.push(explicit);
        available[step.id] = true;
    }
    recipe.steps = operations;
    process.pipeline = recipe;
    process
}

// TOML permits integer spelling for real-valued processor coordinates and
// parameters. Normalize only the schema's real fields, leaving other typed
// metadata untouched.
fn normalize_process(process) {
    let real_fields = [
        "center_lat", "center_lon", "window_m", "pixel_scale_m",
        "source_height_scale_m_per_unit", "source_height_offset_m",
        "src_min_lat", "src_max_lat", "src_min_lon", "src_max_lon",
        "albedo_base_linear", "albedo_detail_strength", "albedo_illumination_radius_m"
    ];
    for key in real_fields {
        if process.contains(key) && type_of(process[key]) == "i64" {
            let value = process[key];
            if value < -9007199254740992 || value > 9007199254740992 {
                throw "Real parameter '" + key + "' cannot represent this integer exactly";
            }
            process[key] = value.to_float();
        }
    }
    process
}

// Catalog discovery and interpretation. The host supplies only a directory
// inventory and document text, then validates typed paths and artifact recipes.
fn dataset_catalog(operation, facts) {
    if operation == "twin_path" { return "Assets.toml"; }
    if operation == "engine_directory" { return "manifests"; }
    if operation == "engine_group_path" { return facts.group + ".toml"; }
    if operation == "engine_entries" {
        let result = [];
        for file in facts.files {
            if file.ends_with(".toml") && file.len > 5 {
                let group = file.sub_string(0, file.len - 5);
                result.push(#{group: group, file: file});
            }
        }
        return result;
    }
    if operation == "decode" {
        let entries = parse_toml(facts.text);
        for key in entries.keys() {
            let entry = entries[key];
            if type_of(entry) != "map" { throw "Dataset '" + key + "' must be a table"; }
            if entry.contains("package_only") && entry.package_only {
                let bundled = entry.contains("bundle") && !entry.bundle.is_empty();
                let recommended = entry.contains("recommended") && entry.recommended;
                if !bundled || recommended {
                    throw "Package-only dataset '" + key + "' needs a bundle target and cannot be recommended";
                }
            }
            if entry.contains("process") {
                let process = normalize_process(entry.process);
                if (process.kind == "pipeline") != process.contains("pipeline") {
                    throw "Dataset '" + key + "': kind=pipeline and process.pipeline must be declared together";
                }
                if process.kind == "pipeline" {
                    process = compile_recipe(process);
                }
                entry.process = process;
                entries[key] = entry;
            }
        }
        return entries;
    }
    throw "Unknown catalog operation: " + operation;
}
