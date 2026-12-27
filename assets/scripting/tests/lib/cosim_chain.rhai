// Observations and verdict of the cosim chain fixture:
// Modelica oscillator -> amplifier -> rigid body, beside a body without a wire.
// The scene that imports this library chooses the amplifier's language.

// `models/Oscillator.mo` amplitude and `models/Amplifier.mo` gain.
const AMPLITUDE = 1.0;
const GAIN_N = 50.0;
const OBSERVE_S = 8.0;

fn start(root) {
    #{
        elapsed: 0.0,
        osc: find_path(root + "/Oscillator"),
        amp: find_path(root + "/Amplifier"),
        target: find_path(root + "/CosimTarget"),
        control: find_path(root + "/ControlBody"),
        max_signal: 0.0,
        max_scaled: 0.0,
        min_scaled: 0.0,
        max_lead: 0.0,
    }
}

fn composed(state) {
    state.osc >= 0 && state.amp >= 0 && state.target >= 0 && state.control >= 0
}

// Returns the state after one simulation tick.
fn observe(state, step_s) {
    state.elapsed += step_s;
    let signal = get(state.osc, "signal");
    if signal != () { state.max_signal = max(state.max_signal, signal); }
    let scaled = get(state.amp, "scaled");
    if scaled != () {
        state.max_scaled = max(state.max_scaled, scaled);
        state.min_scaled = min(state.min_scaled, scaled);
    }
    // Both bodies fall alike, so the difference is the wired force alone.
    let velocity = get(state.target, "velocity_y");
    let reference = get(state.control, "velocity_y");
    if velocity != () && reference != () {
        state.max_lead = max(state.max_lead, velocity - reference);
    }
    state
}

fn finished(state) { state.elapsed >= OBSERVE_S }

fn failures(state) {
    let peak_n = AMPLITUDE * GAIN_N;
    print("[cosim-chain] max signal=" + r4(state.max_signal)
        + " scaled=" + r4(state.min_scaled) + ".." + r4(state.max_scaled)
        + " velocity over control=" + r4(state.max_lead));
    [
        t_range(state.max_signal, 0.98 * AMPLITUDE, 1.02 * AMPLITUDE,
            "the oscillator did not publish its authored amplitude"),
        t_range(state.max_scaled, 0.98 * peak_n, 1.02 * peak_n,
            "the amplifier did not publish the gain-scaled signal"),
        t_range(state.min_scaled, -1.02 * peak_n, -0.98 * peak_n,
            "the amplifier did not follow the signal through its negative half"),
        // F sin(2 pi t) on 1 kg swings the velocity by F / pi = 15.9 m/s.
        t_range(state.max_lead, 14.0, 18.0,
            "the rigid body did not integrate the amplified force"),
    ]
}
