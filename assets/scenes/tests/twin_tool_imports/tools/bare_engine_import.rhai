// A Twin tool that imports an engine tool by its registered name. No file of
// that name sits beside it, so the import belongs to the tool registry.
import "engineering_units" as units;

fn probe() { units::compatible_units("m").len() > 0 }
