# Rhai task-tree schema

> Status: Active · Audience: authors of task helpers and contributors on the task kernel

A scenario returns a tree from `fn task(me, ctx)`. Rhai chooses the actions, conditions and events. Rust checks the tree once and advances it each fixed step. The adapter is
[`task_tree.rs`](../../crates/lunco-scripting-rhai-core/src/task_tree.rs), the kernel [`lunco-behavior`](../../crates/lunco-behavior), which knows nothing about vehicles, USD or Rhai.

## Node schema

Build nodes with the constructors in [`prelude/tasks.rhai`](../../assets/scripting/prelude/tasks.rhai). Each node is a map with a required `kind`:

| `kind` | Required fields | Meaning |
|---|---|---|
| `once` | `act` | call the action once, then succeed |
| `step` | `act`, `done` | call the action until the predicate is true |
| `act_for` | `act`, `secs` | call the action for this simulation time |
| `act_until_event` | `act`, `event`, `src` | call the action until the event arrives from this id or path |
| `wait` | `secs` | succeed after this simulation time |
| `wait_until` | `done` | succeed when the predicate is true |
| `wait_for` | `event` | succeed on the event from anyone |
| `wait_for_from` | `event`, `src` | succeed on the event from this id or path |
| `check` | `check` | succeed or fail at once |
| `seq`, `sel`, `all`, `race`, `reactive_seq`, `reactive_sel` | `items` | compose children (`par_all` and `par_race` build `all` and `race`) |
| `repeat`, `retry` | `n`, `body` | repeat a child, or retry its failures |
| `forever`, `invert`, `force_ok`, `force_fail` | `body` | decorate one child |

An unknown kind, a missing or wrong field, and a field of another kind are errors. `__bt` on the root is reserved.

## Behaviour

- `Running` keeps the node for the next step. `Success` and `Failure` end it. A repeated child starts fresh, with a new dwell time.
- `reactive_seq` and `reactive_sel` check their children from the first one at each step. Use them when a safety condition must interrupt an action; use `seq` or `sel` when a started action should finish.
- An event leaf matches the event's name and source. The full payload goes to `on_event`.

## Leaf callback contract

An action or predicate is a closure with one argument (`|me| ...`) or a named function (`Fn("name")`, declared as `fn name(me)`). `me` is the id of the host entity, and `this` is the scenario's state map. An error in a callback is a script
diagnostic; changes made before it stay.

**Maps are copied.** A helper that changes state must return the map, and the callback assigns it back to `this`.

## Authoring rule

```rhai
fn task(me, ctx) {
    seq([
        step(|m| nav_to(m, [10.0, 0.0, 0.0], 0.6, 2.0), |m| arrived(m, [10.0, 0.0, 0.0], 2.0)),
        once(|m| brake(m)),
        wait_for("SAMPLE_READY"),
    ])
}
```

`on_tick` is for test verdicts only. `mission` observes objectives beside the task. `RunTimeline` and `RunStoredTimeline` turn data into the same tree. Before you add a node kind, compose existing ones; extend the kernel only
for a rule that others can reuse.

Gate: `scripting_task_contract`.
