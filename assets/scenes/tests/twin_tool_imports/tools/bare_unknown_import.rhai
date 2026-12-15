// Negative fixture: a bare import that no tool and no file provides. Tool
// validation resolves the import, so this tool must not load.
import "twin_tool_imports_absent" as absent;

fn probe() { absent::run() }
