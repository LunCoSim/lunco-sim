// Negative fixture for the authored `lint.rhai` policy, which must reject
// `on_tick` in a script outside a `tests/` folder.
fn on_tick(me, ctx) {}
