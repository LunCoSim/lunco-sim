// Twin tool import gate. A bare `import "name"` resolves through the tool
// registry before any file beside the importer, so a Twin tool may import an
// engine tool by name. A path import still names a file and fails to load when
// that file is missing. A bare name that nothing provides fails the tool's
// validation, so that tool does not load either.
const TEST_KIND = "headless";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ListToolLibraries"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false;
    this.elapsed = 0.0;
}

fn twin_tools() {
    let names = [];
    let tools = query("ListToolLibraries", #{});
    if tools == () { return names; }
    for tool in tools.libraries {
        if tool.scope.starts_with("twin:") { names.push(tool.name); }
    }
    names
}

fn engine_tool_reached() {
    let reached = false;
    try {
        import "bare_engine_import" as engine_tool;
        reached = engine_tool::probe();
    } catch (error) {
        reached = false;
    }
    reached
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    let names = twin_tools();
    if !(names.contains("bare_engine_import") && this.elapsed >= 2.0) && this.elapsed < 30.0 {
        return;
    }
    this.done = true;
    report_verdict([
        t_true(names.contains("bare_engine_import"), "Twin tool importing an engine tool by name loads"),
        t_true(engine_tool_reached(), "the imported engine tool runs inside the Twin tool"),
        t_true(!names.contains("bare_unknown_import"), "a bare import that nothing provides keeps its tool from loading"),
        t_true(!names.contains("missing_path_import"), "a missing path import keeps its tool from loading"),
    ], "Twin tool imports", "TWIN_TOOL_IMPORTS");
}
