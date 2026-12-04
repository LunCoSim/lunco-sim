// Generic public-surface assertions invoked by the production API driver.
fn restored(expected) {
    let checks = [];
    for intent in expected.keys() {
        checks.push(t_true(input_binding(intent) == expected[intent], "restored " + intent));
    }
    report_verdict(checks, "TWIN INPUT RESTORATION", "TWIN_INPUT_RESTORATION");
}
// Invalid input profiles are simulation faults and hold admission. An invalid
// runtime UI manifest is a presentation fault and leaves simulation admitted.
fn rejected(code, owner, previous_tick) {
    let readiness = query("GetReadiness", #{});
    let checks = [];
    if owner == "simulation" {
        checks.push(t_true(readiness.faulted && readiness.fault.kind == code,
            "invalid Twin input reports its simulation fault"));
        checks.push(t_true(!readiness.ready && clock_snapshot().sim_tick == previous_tick,
            "invalid input holds admission without crashing"));
    } else {
        checks.push(t_true(readiness.presentation_fault != () && readiness.presentation_fault.kind == code,
            "invalid Twin UI reports its presentation fault"));
        checks.push(t_true(!readiness.faulted,
            "invalid Twin UI does not fault the simulation"));
    }
    report_verdict(checks, "TWIN PRESENTATION REJECTION", "TWIN_PRESENTATION_REJECTION");
}

fn preferences(expected) {
    report_verdict([t_true(get_setting("InputBindingsSettings.bindings") == expected,
        "Twin bindings never modify user preferences")], "TWIN INPUT PREFERENCES", "TWIN_INPUT_PREFERENCES");
}
