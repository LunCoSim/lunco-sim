//! The limits of a Rhai tool that runs alone in its own process.
//!
//! `luncosim run` evaluates one file of the user from start to end, outside
//! every simulation. It builds whole scenes, so it gets more room than
//! [`rhai_limits`](crate::rhai_limits) gives a script that shares a process with
//! the simulation. The limits are finite, so a loop without an end stops with an
//! error and not with a full memory. No engine of a simulation uses them.

use rhai::Engine;

use crate::rhai_limits;

/// Rhai operations of one run: some minutes of work.
pub const MAX_OPERATIONS: u64 = 5_000_000_000;
/// Bytes of one text, and of one file that a tool reads.
pub const MAX_STRING_BYTES: usize = 64 * 1024 * 1024;
/// Items of one array, with those of the arrays inside it.
pub const MAX_ARRAY_ITEMS: usize = 2_000_000;
/// Entries of one map, with those of the maps inside it.
pub const MAX_MAP_ENTRIES: usize = 500_000;
/// Points, and also faces, of one mesh.
pub const MAX_MESH_ITEMS: usize = 4_000_000;
/// Functions that can be inside each other: the limit of every other engine,
/// because it protects the stack of the process.
pub const MAX_CALL_LEVELS: usize = 64;

/// Give `engine` the limits of a tool.
pub fn apply(engine: &mut Engine) {
    engine.set_max_operations(MAX_OPERATIONS);
    engine.set_max_call_levels(MAX_CALL_LEVELS);
    engine.set_max_string_size(MAX_STRING_BYTES);
    engine.set_max_array_size(MAX_ARRAY_ITEMS);
    engine.set_max_map_size(MAX_MAP_ENTRIES);
    engine.set_max_expr_depths(
        rhai_limits::MAX_GLOBAL_EXPR_DEPTH,
        rhai_limits::MAX_FUNCTION_EXPR_DEPTH,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A text as long as a large scene, a long list and a long loop.
    const LARGE: &[&str] = &[
        "let text = \"0123456789\"; while text.len < 600000 { text += text; } text.len",
        "let list = []; list.pad(20000, 0.0); list.len",
        "let n = 0; while n < 1100000 { n += 1; } n",
    ];

    #[test]
    fn a_tool_has_room_for_a_whole_scene_and_a_simulation_script_has_not() {
        let mut tool = crate::new_engine();
        apply(&mut tool);
        let mut simulation = crate::new_engine();
        rhai_limits::apply(&mut simulation);
        for script in LARGE {
            assert!(tool.eval::<i64>(script).is_ok(), "{script}");
            assert!(simulation.eval::<i64>(script).is_err(), "{script}");
        }
    }

    #[test]
    fn a_tool_is_still_limited() {
        let mut tool = crate::new_engine();
        apply(&mut tool);
        for script in [
            "let text = \"0123456789\"; loop { text += text; }",
            "let list = []; list.pad(2000001, 0.0);",
        ] {
            assert!(tool.run(script).is_err(), "{script}");
        }
        assert!(tool.max_operations() > 0);
        assert!(tool.max_map_size() > 0);
        assert!(tool.max_call_levels() > 0);
    }
}
