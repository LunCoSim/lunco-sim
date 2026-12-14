// Negative fixture: a path import always names a file, so a missing file must
// keep this tool from loading.
import "./absent_helper" as absent;

fn probe() { absent::run() }
