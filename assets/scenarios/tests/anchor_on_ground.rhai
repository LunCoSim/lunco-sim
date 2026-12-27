// `lunco:anchor:heightReference = "terrain"` on the georeferenced Earth field of
// terrain_imagery/anchor_on_ground.usda: a prim authored at a latitude and
// longitude stands on the ground that `GroundAtGeolocation` reports there, and
// `lunco:anchor:height` raises it above that ground.
//
// Negative cases: places outside the map and an unknown height reference are
// refused with an error in `RuntimeDiagnostics`; a refused body does not fall.
const TEST_KIND = "headless";
const PIN = "/World/Pin";
const MAST = "/World/Mast";
const CRATE = "/World/Crate";
const OUTSIDE = "/World/Outside";
const OUTSIDE_CRATE = "/World/OutsideCrate";
const WRONG_TOKEN = "/World/WrongToken";
const PIN_PLACE = [45.254, 20.405];
const CRATE_PLACE = [45.2465, 20.396];
const MAX_TICKS = 20000;
// The crate is a 1 m cube: at rest on the ground its centre is half that above it.
const REST_HEIGHT = 0.5;
const REST_TOLERANCE = 0.05;
// Its anchor holds its centre 1 m above the ground, half a metre of free fall.
// Physics puts a body to sleep after 0.5 s at rest; 10 s is ample for both.
const MAX_FALL_TICKS = 600;

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [],
      entity_reads: [find_path(PIN), find_path(MAST), find_path(CRATE),
          find_path(OUTSIDE_CRATE), find_path(WRONG_TOKEN)],
      entity_writes: [],
      query_reads: ["GetReadiness", "TerrainHeight", "GroundAtGeolocation", "RuntimeDiagnostics", "QueryPhysicsState"],
      required_inputs: []}
}

fn on_start(me, ctx) {
    this.checks = [];
    this.outside_y = ();
    this.ticks = 0;
    this.fall_ticks = 0;
    this.done = false;
}

fn check(ok, message) { this.checks.push(t_true(ok, message)); }

fn ground_at(place) { query("GroundAtGeolocation", #{lat: place[0], lon: place[1]}) }

fn apart(a, b) {
    let x = a[0] - b[0];
    let y = a[1] - b[1];
    let z = a[2] - b[2];
    (x * x + y * y + z * z).sqrt()
}

// The error with `code` for the prim at `path`, or `()`.
fn refusal(path, code) {
    for finding in query("RuntimeDiagnostics").findings {
        if finding.subject == path && finding.code == code && finding.severity == "error" {
            return finding;
        }
    }
    ()
}

fn check_placed() {
    let ground = ground_at(PIN_PLACE);
    let pin = world_pos(find_path(PIN));
    let mast = world_pos(find_path(MAST));
    print(`[anchor] ground ${ground}, pin ${pin}, mast ${mast}`);
    if ground == () || ground.found != true || pin == () || mast == () {
        this.check(false, `the pin, the mast and their ground exist: ${pin}, ${mast}, ${ground}`);
        return;
    }
    this.check(apart(pin, ground.position) < 0.005,
        `the pin stands at ${ground.position}: ${pin}`);
    this.check((apart(mast, pin) - 2.0).abs() < 0.005 && (mast[1] - pin[1] - 2.0).abs() < 0.005,
        `the mast stands 2 m above the ground: ${mast} over ${pin}`);
}

fn check_refused() {
    for path in [OUTSIDE, OUTSIDE_CRATE] {
        this.check(refusal(path, "ground-anchor-outside-map") != (),
            `${path} is refused outside the map: ${query("RuntimeDiagnostics").findings}`);
    }
    let wrong = refusal(WRONG_TOKEN, "geodetic-anchor-invalid");
    this.check(wrong != () && wrong.message.contains("sealevel"),
        `the unknown height reference is refused by name: ${wrong}`);
    let at = world_pos(find_path(WRONG_TOKEN));
    this.check(at != () && apart(at, [3.0, 200.0, 4.0]) < 0.005,
        `a refused declaration does not move the prim: ${at}`);
    for path in [PIN, MAST, CRATE] {
        for finding in query("RuntimeDiagnostics").findings {
            this.check(finding.producer != "ground-anchor" || finding.subject != path,
                `${path} has a place: ${finding}`);
        }
    }
}

// Whether the crate has come to rest, or has had time enough to.
fn crate_rests() {
    this.fall_ticks += 1;
    let body = query("QueryPhysicsState", #{id: find_path(CRATE)});
    body.sleeping || this.fall_ticks > MAX_FALL_TICKS
}

fn check_settled() {
    let ground = ground_at(CRATE_PLACE);
    let crate_at = world_pos(find_path(CRATE));
    if ground == () || ground.found != true || crate_at == () {
        this.check(false, `the crate and its ground exist: ${crate_at}, ${ground}`);
        return;
    }
    let below = query("TerrainHeight", #{x: crate_at[0], z: crate_at[2]});
    let gap = if below.found { crate_at[1] - below.height } else { -1.0 };
    print(`[anchor] crate ${crate_at}, ${gap} m above the ground, placed at ${ground.position}`);
    this.check(this.fall_ticks <= MAX_FALL_TICKS, "the crate comes to rest");
    this.check((gap - REST_HEIGHT).abs() < REST_TOLERANCE,
        `the crate falls from its anchor and rests on the terrain: its centre is ${gap} m above it`);
    let x = crate_at[0] - ground.position[0];
    let z = crate_at[2] - ground.position[2];
    this.check((x * x + z * z).sqrt() < 2.0,
        `the crate rests at its latitude and longitude: ${crate_at} against ${ground.position}`);
    let outside = world_pos(find_path(OUTSIDE_CRATE));
    this.check(outside != () && this.outside_y != () && (outside[1] - this.outside_y).abs() < 0.001,
        `the refused crate does not fall: ${outside} from height ${this.outside_y}`);
}

fn task(me, ctx) {
    seq([
        wait_until(|m| {
            let here = query("TerrainHeight", #{x: 0.0, z: 0.0});
            query("GetReadiness").ready && here != () && here.found == true
        }),
        once(|m| {
            this.check_placed();
            this.check_refused();
            let outside = world_pos(find_path(OUTSIDE_CRATE));
            if outside != () { this.outside_y = outside[1]; }
        }),
        wait_until(|m| this.crate_rests()),
        once(|m| {
            this.check_settled();
            this.done = true;
            report_verdict(this.checks, "ANCHOR ON GROUND", "ANCHOR_ON_GROUND");
        })
    ])
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks > MAX_TICKS {
        this.done = true;
        fail_fast(`the terrain was not ready after ${MAX_TICKS} ticks`,
            "ANCHOR ON GROUND", "ANCHOR_ON_GROUND");
    }
}
