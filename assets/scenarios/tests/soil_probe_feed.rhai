// Gate for LunCo.Sensors.SoilProbe.ProbeFeed: one boundary, two frame sources,
// one SerialFeed. LiveProbe takes the text lines of a board, as `serial.lines`
// events carry them, through the `serial_feed` tool and calibrates them with its
// authored dry/wet counts; SimProbe and SimTwin run the
// simulated soil, sensor, A0 signal and sketch layers into the same feed.

const EPOCH = 1786442400.0; // 2026-08-11T10:00:00Z, authored on the simulated probes
const LIVE_TIMEOUT = 4.0;   // longest wait for one read of the line or a stale verdict

fn simulation_dependencies(me, ctx) {
    let probes = [find_path("/World/LiveProbe"), find_path("/World/SimProbe"), find_path("/World/SimTwin")];
    #{ modelica_entities: probes, entity_reads: probes, entity_writes: probes,
       query_reads: [], required_inputs: [] }
}

fn write(entity, writes) {
    cmd("SetPorts", #{target: entity, writes: writes}).ok
}

fn read(entity) {
    #{ wetness: get(entity, "wetness"), sequence: get(entity, "sequence"),
       watering: get(entity, "watering"), mode: get(entity, "mode"),
       valid: get(entity, "valid"), time: get(entity, "source_time_s"),
       raw: get(entity, "raw_counts"), seen: get(entity, "frames_seen") }
}

fn same(a, b) {
    a.wetness == b.wetness && a.sequence == b.sequence && a.valid == b.valid
        && a.time == b.time && a.raw == b.raw && a.mode == b.mode
}

// What the Twin declares for a board on one serial port.
fn source(target) {
    #{ prefix: "/dev/ttyACM0", baud: 115200, target: target, mode: 2 }
}

// The data of a `serial.lines` event: `connection` has printed `count` lines, of
// which `text`, received at `at`, is the last. Without text it only opened.
fn printed(connection, count, text, at) {
    let lines = if text == () { [] } else { [#{ number: count, time_s: at, text: text, error: "" }] };
    #{ prefix: "/dev/ttyACM0", time_s: at, ports: [
        #{ port: "/dev/ttyACM0", error: "", connection: connection, count: count, lines: lines }] }
}

fn deliver(target, data) {
    serial_feed::apply(source(target), data).ok
}

// Events that must write nothing, each with a visible reason or none needed.
fn check_refusals() {
    let two = printed(9, 1, "570", EPOCH);
    two.ports += two.ports[0];
    let busy = printed(9, 1, "570", EPOCH);
    busy.ports[0].error = "/dev/ttyACM0 is in use by another program or LunCoSim";
    let other = printed(9, 1, "570", EPOCH);
    other.prefix = "/dev/ttyACM1";
    let ambiguous = serial_feed::apply(source("/World/LiveProbe"), two);
    let refused = serial_feed::apply(source("/World/LiveProbe"), busy);
    let missing = serial_feed::apply(source("/World/NoProbe"), printed(9, 1, "570", EPOCH));
    let ignored = serial_feed::apply(source("/World/LiveProbe"), other);
    let absent = serial_feed::apply(source("/World/LiveProbe"), #{ prefix: "/dev/ttyACM0", time_s: EPOCH, ports: [] });
    [
        t_true(!ambiguous.ok && ambiguous.error.contains("matches 2 serial ports"),
               "a source that matches two ports is refused: " + ambiguous.error),
        t_true(!refused.ok && refused.error.contains("in use"), "a port error is passed on: " + refused.error),
        t_true(!missing.ok && missing.error.contains("/World/NoProbe"),
               "a boundary that is not in the scene is refused: " + missing.error),
        t_true(ignored.ok && absent.ok, "another source's lines and an absent device are no error"),
        t_true(serial_feed::number("570") == 570.0 && serial_feed::number("-1.5") == -1.5
               && serial_feed::number("5x0") == () && serial_feed::number("") == ()
               && serial_feed::number("nan") == () && serial_feed::number("inf") == (),
               "only a finite number is a reading"),
    ]
}

fn on_start(me, ctx) {
    this.live = find_path("/World/LiveProbe");
    this.sim = find_path("/World/SimProbe");
    this.twin = find_path("/World/SimTwin");
    this.elapsed = 0.0;
    this.phase = 0;
    this.live_step = 0;
    this.live_since = 0.0;
    this.live_done = false;
    this.sim_done = false;
    this.done = false;
    this.checks = check_refusals();
    this.live_opened = deliver("/World/LiveProbe", printed(1, 0, (), EPOCH));
}

fn live_wait(t, what) {
    if t - this.live_since > LIVE_TIMEOUT {
        this.checks += [t_true(false, `live feed did not ${what} within ${LIVE_TIMEOUT} s`)];
        this.live_done = true;
    }
}

fn live_next(t, data) {
    this.live_step += 1;
    this.live_since = t;
    if data != () && !deliver("/World/LiveProbe", data) {
        this.checks += [t_true(false, `live line ${this.live_step} was rejected`)];
        this.live_done = true;
    }
}

// Live frames advance on the feed's reads, not on fixed times, so the
// verdict does not depend on where a tick falls between two reads.
fn tick_live(t) {
    let live = read(this.live);
    switch this.live_step {
        0 => {
            // The feed takes the new line at its next read, before its first frame.
            if t < 0.5 { return; }
            // The same frame goes to both boundaries; only the live one may read it.
            // 570 counts with the live prim's authored 820/320 calibration is wetness 0.5.
            this.sim_written = deliver("/World/SimProbe", printed(1, 1, "570", EPOCH + 30.0));
            this.live_next(t, printed(1, 1, "570", EPOCH + 30.0));
        }
        1 => {
            if live.seen < 1.0 { return this.live_wait(t, "read the first frame"); }
            this.checks += [
                t_true(this.live_opened && this.sim_written, "lines are accepted by both boundaries"),
                t_true(live.raw == 570.0 && live.mode == 2.0 && live.valid == 1.0 && live.sequence == 1.0,
                       `live frame publishes one valid sample (seq ${live.sequence}, valid ${live.valid})`),
                t_true(abs(live.wetness - 0.5) < 1.0e-12,
                       `the prim's authored dry/wet counts calibrate the live frame (${live.wetness})`),
                t_true(live.time == EPOCH + 30.0, "sample time is the frame's receipt UTC"),
            ];
            this.live_first = live;
            this.live_next(t, printed(1, 2, "5x0", EPOCH + 31.0));
        }
        2 => {
            if live.seen < 2.0 { return this.live_wait(t, "read the unreadable frame"); }
            this.checks += [
                t_true(live.valid == 0.0 && live.sequence == 2.0,
                       "an unreadable live frame advances the sequence with the sample invalid"),
                t_true(live.wetness == 0.5 && live.time == EPOCH + 30.0,
                       "an unreadable live frame publishes no wetness or time"),
            ];
            this.live_next(t, printed(1, 3, "320", EPOCH + 29.0));
        }
        3 => {
            if live.seen < 3.0 { return this.live_wait(t, "read the out-of-order frame"); }
            this.checks += [
                t_true(live.valid == 0.0 && live.sequence == 3.0 && live.wetness == 0.5,
                       "a frame received before the last sample is rejected"),
            ];
            this.live_quiet_seq = live.sequence;
            this.live_next(t, ());
        }
        4 => {
            if live.sequence == this.live_quiet_seq { return this.live_wait(t, "report a silent line"); }
            this.checks += [
                t_true(live.valid == 0.0 && live.sequence == this.live_quiet_seq + 1.0,
                       "a silent live line advances the sequence once, invalid"),
            ];
            this.live_watering_written = write(this.live, [["watering_seq", 1.0]]);
            this.live_next(t, printed(1, 4, "320", EPOCH + 40.0));
        }
        5 => {
            if live.seen < 4.0 { return this.live_wait(t, "resume after silence"); }
            this.checks += [
                t_true(live.valid == 1.0 && live.sequence == this.live_quiet_seq + 2.0
                       && abs(live.wetness - 1.0) < 1.0e-12 && live.time == EPOCH + 40.0,
                       "the next live frame makes the feed valid again"),
                t_true(this.live_watering_written && live.watering == 1.0,
                       "a live boundary passes the watering event through"),
            ];
            // Flip to the simulated probe. Its line counts from the board's start and its
            // clock from epoch 0, both behind the live line.
            this.live_flip_seq = live.sequence;
            this.checks += [t_true(write(this.live, [["simulated", 1.0]]), "the source switch is accepted")];
            this.live_next(t, ());
        }
        6 => {
            if live.mode != 1.0 || live.sequence == this.live_flip_seq {
                return this.live_wait(t, "publish the simulated line after the flip");
            }
            this.checks += [
                t_true(live.valid == 1.0 && live.sequence == this.live_flip_seq + 1.0
                       && live.raw >= 670.0 && live.raw <= 700.0 && live.time < EPOCH,
                       `a source flip starts a new line: its next frame is valid despite an older clock (raw ${live.raw}, valid ${live.valid})`),
                t_true(abs(live.wetness - (live.raw - 820.0) / (320.0 - 820.0)) < 1.0e-9,
                       "the flipped line keeps the prim's authored calibration"),
            ];
            // Flip back while the board is opened again: a new connection, counting from zero.
            this.checks += [t_true(write(this.live, [["simulated", 0.0]]), "the source switches back")];
            this.live_next(t, printed(7, 0, (), EPOCH));
        }
        7 => {
            if live.seen != 0.0 { return this.live_wait(t, "open the new connection"); }
            // A replayed trace on the new connection may carry times older than any earlier line.
            this.live_next(t, printed(7, 1, "570", EPOCH + 10.0));
        }
        8 => {
            if live.seen < 1.0 { return this.live_wait(t, "read the first frame of the new line"); }
            this.checks += [
                t_true(live.valid == 1.0 && live.mode == 2.0 && live.time == EPOCH + 10.0
                       && abs(live.wetness - 0.5) < 1.0e-12,
                       "a new connection replays older timestamps as a valid line"),
            ];
            this.live_done = true;
        }
    }
}

fn tick_sim(t) {
    if this.phase == 0 && t >= 3.0 {
        let sim = read(this.sim);
        let twin = read(this.twin);
        this.base = sim;
        this.checks += [
            t_true(sim.raw != 570.0 && sim.mode == 1.0,
                   "simulated source ignores the board's frames and reports synthetic mode"),
            t_true(sim.raw >= 670.0 && sim.raw <= 700.0,
                   `sketch frame holds the dry-baseline ADC count (raw ${sim.raw})`),
            t_true(abs(sim.wetness - (sim.raw - 800.0) / (300.0 - 800.0)) < 1.0e-9,
                   "serial feed calibrates the frame with the model's default dry/wet counts"),
            t_true(sim.valid == 1.0 && sim.sequence >= 5.0 && sim.sequence <= 6.0,
                   `feed publishes one valid sample per 0.5 s frame (seq ${sim.sequence})`),
            t_true(sim.time - EPOCH > t - 0.6 && sim.time - EPOCH <= t,
                   "sample time is the authored UTC epoch plus simulation time"),
            t_true(same(twin, sim), "identical simulated probes publish identical samples"),
        ];
        this.watering_written = write(this.sim, [["watering_seq", 1.0]])
            && write(this.twin, [["watering_seq", 1.0]]);
        this.phase = 1;
        return;
    }

    if this.phase == 1 && t >= 9.0 {
        let sim = read(this.sim);
        let twin = read(this.twin);
        this.wet = sim;
        this.checks += [
            t_true(this.watering_written && sim.watering == 1.0, "watering event reaches the boundary"),
            t_true(sim.wetness > this.base.wetness + 0.3 && sim.raw < this.base.raw - 150.0,
                   `soil wets the probe and lowers the ADC count (${this.base.raw} -> ${sim.raw})`),
            t_true(same(twin, sim), "replay of the same inputs is identical after watering"),
        ];
        this.missed_written = write(this.sim, [["fault_missed", 1.0]]);
        this.phase = 2;
        return;
    }

    if this.phase == 2 && t >= 11.0 {
        let sim = read(this.sim);
        this.checks += [
            t_true(this.missed_written && sim.valid == 0.0, "corrupted frames invalidate the sample"),
            t_true(sim.sequence >= this.wet.sequence + 3.0,
                   "each corrupted frame still advances the sequence"),
            t_true(sim.time <= this.wet.time + 1.0, "corrupted frames publish no new sample time"),
        ];
        this.missed = sim;
        this.stale_written = write(this.sim, [["fault_missed", 0.0], ["fault_stale", 1.0]]);
        this.phase = 3;
        return;
    }

    if this.phase == 3 && t >= 14.0 {
        this.stale_seq = read(this.sim).sequence;
        this.phase = 4;
        return;
    }

    if this.phase == 4 && t >= 15.0 {
        let sim = read(this.sim);
        let advanced = sim.sequence - this.missed.sequence;
        this.checks += [
            t_true(this.stale_written && sim.valid == 0.0, "a silent line marks the feed stale"),
            t_true(advanced >= 1.0 && advanced <= 2.0 && sim.sequence == this.stale_seq,
                   `staleness advances the sequence once, then holds (advanced ${advanced})`),
        ];
        this.resume_written = write(this.sim, [["fault_stale", 0.0]]);
        this.phase = 5;
        return;
    }

    if this.phase == 5 && t >= 17.0 {
        let sim = read(this.sim);
        let twin = read(this.twin);
        this.checks += [
            t_true(this.resume_written && sim.valid == 1.0 && sim.sequence > this.stale_seq,
                   "frames resume and the feed is valid again"),
            t_true(sim.raw == twin.raw && sim.wetness == twin.wetness,
                   "after recovery the frame payload and wetness match the fault-free twin"),
        ];
        this.sim_done = true;
    }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    let t = this.elapsed;
    if !this.live_done { this.tick_live(t); }
    if !this.sim_done { this.tick_sim(t); }
    if this.live_done && this.sim_done {
        this.done = true;
        report_verdict(this.checks, "SOIL PROBE FEED", "SOIL_PROBE_FEED");
    }
}
