// Solver diagnostics are advisory: they never clamp the owner or hold physics.
// A Twin replaces this policy to change the severity, the wording or the rules.
fn lint_physics(facts) {
    let findings = [];
    if facts.substeps > facts.standard_substeps {
        findings.push(#{rule: "physics-substeps-above-standard", severity: "error", subject: "Physics solver",
            message: "Potential performance issue: physics uses " + facts.substeps
                + " substeps per tick; the scene's own count is " + facts.standard_substeps
                + ". The higher resolution remains enabled; verify its numerical need."});
    }
    // Millimetres to one decimal.
    let mm = |metres| (metres * 10000.0).round() / 10.0;
    for contact in facts.contacts {
        // A discrete solver cannot keep penetration below about one substep of
        // travel at the approach speed. Depth within that bound reports the impact,
        // not a solver failure; depth beyond it is a finding at any speed.
        let travel = contact.approach_speed_mps * contact.substep_s;
        let bound = max(contact.limit_m, 1.5 * travel);
        let pair = contact.body0 + " and " + contact.body1;
        let speed = (contact.approach_speed_mps * 10.0).round() / 10.0;
        let context = " at " + speed + " m/s (one substep of travel is " + mm.call(travel)
            + " mm); the " + if contact.authored { "authored" } else { "default" }
            + " limit is " + mm.call(contact.limit_m) + " mm.";
        if contact.ended {
            findings.push(#{rule: "physics-contact-penetration",
                severity: if contact.peak_m > bound { "warn" } else { "info" }, subject: contact.body0,
                message: pair + " cleared after peaking at " + mm.call(contact.peak_m) + " mm" + context});
            continue;
        }
        findings.push(#{rule: "physics-contact-penetration",
            severity: if contact.penetration_m > bound { "warn" } else { "info" }, subject: contact.body0,
            message: pair + " penetrate by " + mm.call(contact.penetration_m) + " mm" + context});
    }
    findings
}
