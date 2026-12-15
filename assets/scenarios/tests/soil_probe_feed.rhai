// Gate for LunCo.Sensors.SoilProbe.ProbeFeed: one boundary, two frame sources,
// one SerialFeed. LiveProbe takes raw bridge frames through port writes and
// calibrates them with its authored dry/wet counts; SimProbe and SimTwin run the
// simulated soil, sensor, A0 signal and sketch layers into the same feed.

const EPOCH = 1786442400.0; // 2026-08-11T10:00:00Z, authored on the simulated probes
const LIVE_TIMEOUT = 4.0;   // longest wait for one bridge read or a stale verdict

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

// One bridge frame: the payload, the running line count, whether it parsed,
// and the receipt UTC. The bridge sends nothing else.
fn frame(counts, line, readable, at) {
    [["frame_counts", counts], ["line_frames", line], ["frame_readable", readable],
     ["frame_time_s", at], ["feed_mode", 2.0]]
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
    this.checks = [];
    // The same frame goes to both boundaries; only the live one may read it.
    // 570 counts with the live prim's authored 820/320 calibration is wetness 0.5.
    let first = frame(570.0, 1.0, 1.0, EPOCH + 30.0);
    this.live_written = write(this.live, first);
    this.sim_written = write(this.sim, first);
}

fn live_wait(t, what) {
    if t - this.live_since > LIVE_TIMEOUT {
        this.checks += [t_true(false, `live feed did not ${what} within ${LIVE_TIMEOUT} s`)];
        this.live_done = true;
    }
}

fn live_next(t, writes) {
    this.live_step += 1;
    this.live_since = t;
    if writes.len() > 0 && !write(this.live, writes) {
        this.checks += [t_true(false, `live frame write ${this.live_step} was rejected`)];
        this.live_done = true;
    }
}

// Live frames advance on the bridge's reads, not on fixed times, so the
// verdict does not depend on where a tick falls between two reads.
fn tick_live(t) {
    let live = read(this.live);
    switch this.live_step {
        0 => {
            if live.seen < 1.0 { return this.live_wait(t, "read the first frame"); }
            this.checks += [
                t_true(this.live_written && this.sim_written, "bridge frame writes were accepted"),
                t_true(live.raw == 570.0 && live.mode == 2.0 && live.valid == 1.0 && live.sequence == 1.0,
                       `live frame publishes one valid sample (seq ${live.sequence}, valid ${live.valid})`),
                t_true(abs(live.wetness - 0.5) < 1.0e-12,
                       `the prim's authored dry/wet counts calibrate the live frame (${live.wetness})`),
                t_true(live.time == EPOCH + 30.0, "sample time is the frame's receipt UTC"),
            ];
            this.live_first = live;
            this.live_next(t, frame(0.0, 2.0, 0.0, EPOCH + 31.0));
        }
        1 => {
            if live.seen < 2.0 { return this.live_wait(t, "read the unreadable frame"); }
            this.checks += [
                t_true(live.valid == 0.0 && live.sequence == 2.0,
                       "an unreadable live frame advances the sequence with the sample invalid"),
                t_true(live.wetness == 0.5 && live.time == EPOCH + 30.0,
                       "an unreadable live frame publishes no wetness or time"),
            ];
            this.live_next(t, frame(320.0, 3.0, 1.0, EPOCH + 29.0));
        }
        2 => {
            if live.seen < 3.0 { return this.live_wait(t, "read the out-of-order frame"); }
            this.checks += [
                t_true(live.valid == 0.0 && live.sequence == 3.0 && live.wetness == 0.5,
                       "a frame received before the last sample is rejected"),
            ];
            this.live_quiet_seq = live.sequence;
            this.live_next(t, []);
        }
        3 => {
            if live.sequence == this.live_quiet_seq { return this.live_wait(t, "report a silent line"); }
            this.checks += [
                t_true(live.valid == 0.0 && live.sequence == this.live_quiet_seq + 1.0,
                       "a silent live line advances the sequence once, invalid"),
            ];
            this.live_watering_written = write(this.live, [["watering_seq", 1.0]]);
            this.live_next(t, frame(320.0, 4.0, 1.0, EPOCH + 40.0));
        }
        4 => {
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
            this.live_next(t, [["simulated", 1.0]]);
        }
        5 => {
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
            // Flip back as a new bridge connection: a new line identity, counting from zero.
            this.live_next(t, [["simulated", 0.0], ["line_id", 7.0], ["line_frames", 0.0]]);
        }
        6 => {
            if live.seen != 0.0 { return this.live_wait(t, "open the new bridge line"); }
            // A replayed trace on the new connection may carry times older than any earlier line.
            this.live_next(t, frame(570.0, 1.0, 1.0, EPOCH + 10.0));
        }
        7 => {
            if live.seen < 1.0 { return this.live_wait(t, "read the first frame of the new line"); }
            this.checks += [
                t_true(live.valid == 1.0 && live.mode == 2.0 && live.time == EPOCH + 10.0
                       && abs(live.wetness - 0.5) < 1.0e-12,
                       "a new bridge connection replays older timestamps as a valid line"),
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
                   "simulated source ignores bridge frames and reports synthetic mode"),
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
