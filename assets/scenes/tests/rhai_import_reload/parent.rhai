// Imports marker.rhai from the engine library and reports what it says. The
// rhai_import_reload test runs it again after each edit of the module.
import "lunco://scenes/tests/rhai_import_reload/marker.rhai" as probe;

fn on_start(me, ctx) {
    emit("IMPORT_RELOAD_MARKER", probe::marker());
}
