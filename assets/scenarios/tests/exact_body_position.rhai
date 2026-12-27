// A body's position ports carry the authored f64 translation, not its f32
// rounding in the drawn transform.
const TEST_KIND = "headless";

const DIRECT = "/ExactBodyPosition/Direct";
const NESTED = "/ExactBodyPosition/Rack/Nested";
const AUTHORED_Y = 1.1;
const NESTED_Y = 1.3; // 0.7 in the rack's parent, 0.6 in the rack
const MOVED = [0.3, 2.3, 0.0];
const TOLERANCE = 0.000000000001;
const SETTLE_TICKS = 30;

fn simulation_dependencies(me, ctx) {
    let direct = find_path(DIRECT);
    let nested = find_path(NESTED);
    #{ modelica_entities: [], entity_reads: [direct, nested], entity_writes: [direct],
       query_reads: [], required_inputs: [] }
}

fn exact(value, expected, what) {
    t_true(value != () && (value - expected).abs() < TOLERANCE,
        what + " reads " + value + ", expected " + expected)
}

fn on_start(me, ctx) {
    this.ticks = 0;
    this.checks = [];
}

fn on_tick(me, ctx) {
    this.ticks += 1;
    let direct = find_path(DIRECT);
    let nested = find_path(NESTED);
    if this.ticks == SETTLE_TICKS {
        // Control: the drawn transform is f32, and the tolerance tells it apart.
        let drawn = get(direct, "Transform.translation.y");
        this.checks.push(t_true(drawn != () && (drawn - AUTHORED_Y).abs() > 1000.0 * TOLERANCE,
            "the drawn translation " + drawn + " cannot show an f32 rounding"));
        this.checks.push(exact(get(direct, "position_y"), AUTHORED_Y, "a body placed in the scene"));
        this.checks.push(exact(get(nested, "position_y"), NESTED_Y, "a body placed in a rack"));
        let moved = cmd("MoveEntity", #{ entity_id: direct, translation: MOVED });
        this.checks.push(t_true(moved.ok != false, "the move was refused: " + moved));
    }
    if this.ticks == 2 * SETTLE_TICKS {
        this.checks.push(exact(get(direct, "position_x"), MOVED[0], "a moved body's x"));
        this.checks.push(exact(get(direct, "position_y"), MOVED[1], "a moved body's y"));
        report_verdict(this.checks, "EXACT BODY POSITION", "EXACT_BODY_POSITION");
    }
}
