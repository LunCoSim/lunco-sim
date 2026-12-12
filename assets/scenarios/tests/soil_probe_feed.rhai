// Gate for LunCo.Sensors.SoilProbe.ProbeFeed: one boundary, two sources.
// LiveProbe takes bridge-style port writes; SimProbe and SimTwin run the
// simulated soil, sensor, A0 signal, sketch and serial feed layers.

const EPOCH = 1786442400.0; // 2026-08-11T10:00:00Z, authored on the simulated probes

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
       raw: get(entity, "raw_counts") }
}

fn same(a, b) {
    a.wetness == b.wetness && a.sequence == b.sequence && a.valid == b.valid
        && a.time == b.time && a.raw == b.raw && a.mode == b.mode
}

fn on_start(me, ctx) {
    this.live = find_path("/World/LiveProbe");
    this.sim = find_path("/World/SimProbe");
    this.twin = find_path("/World/SimTwin");
    this.elapsed = 0.0;
    this.phase = 0;
    this.done = false;
    this.checks = [];
    // The same bridge sample goes to both boundaries; only the live one may publish it.
    let bridge = [["moisture", 0.4123], ["sample_seq", 7.0], ["sample_valid", 1.0],
                  ["sample_time_s", EPOCH + 30.0], ["feed_mode", 2.0]];
    this.live_written = write(this.live, bridge);
    this.sim_written = write(this.sim, bridge);
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    let t = this.elapsed;

    if this.phase == 0 && t >= 3.0 {
        let live = read(this.live);
        let sim = read(this.sim);
        let twin = read(this.twin);
        this.base = sim;
        this.checks += [
            t_true(this.live_written && this.sim_written, "bridge-style port writes were accepted"),
            t_true(live.wetness == 0.4123 && live.sequence == 7.0 && live.valid == 1.0
                   && live.mode == 2.0 && live.time == EPOCH + 30.0,
                   "live source publishes the bridge sample unchanged"),
            t_true(sim.wetness != 0.4123 && sim.mode == 1.0,
                   "simulated source ignores bridge writes and reports synthetic mode"),
            t_true(sim.raw >= 670.0 && sim.raw <= 700.0,
                   `sketch frame holds the dry-baseline ADC count (raw ${sim.raw})`),
            t_true(abs(sim.wetness - (sim.raw - 800.0) / (300.0 - 800.0)) < 1.0e-9,
                   "serial feed calibrates the frame with the dry/wet counts"),
            t_true(sim.valid == 1.0 && sim.sequence >= 5.0 && sim.sequence <= 6.0,
                   `feed publishes one valid sample per 0.5 s frame (seq ${sim.sequence})`),
            t_true(sim.time - EPOCH > t - 0.6 && sim.time - EPOCH <= t,
                   "sample time is the authored UTC epoch plus simulation time"),
            t_true(same(twin, sim), "identical simulated probes publish identical samples"),
        ];
        this.live_base = live;
        this.watering_written = write(this.sim, [["watering_seq", 1.0]])
            && write(this.twin, [["watering_seq", 1.0]])
            && write(this.live, [["watering_seq", 1.0]]);
        this.phase = 1;
        return;
    }

    if this.phase == 1 && t >= 9.0 {
        let live = read(this.live);
        let sim = read(this.sim);
        let twin = read(this.twin);
        this.wet = sim;
        this.checks += [
            t_true(this.watering_written && sim.watering == 1.0, "watering event reaches the boundary"),
            t_true(sim.wetness > this.base.wetness + 0.3 && sim.raw < this.base.raw - 150.0,
                   `soil wets the probe and lowers the ADC count (${this.base.raw} -> ${sim.raw})`),
            t_true(same(twin, sim), "replay of the same inputs is identical after watering"),
            t_true(live.watering == 1.0 && abs(live.raw - this.live_base.raw) <= 1.0,
                   `a live boundary records watering without wetting its simulated soil (raw ${live.raw})`),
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
        this.done = true;
        this.checks += [
            t_true(this.resume_written && sim.valid == 1.0 && sim.sequence > this.stale_seq,
                   "frames resume and the feed is valid again"),
            t_true(sim.raw == twin.raw && sim.wetness == twin.wetness,
                   "feed faults leave the physical and signal layers untouched"),
        ];
        report_verdict(this.checks, "SOIL PROBE FEED", "SOIL_PROBE_FEED");
    }
}
