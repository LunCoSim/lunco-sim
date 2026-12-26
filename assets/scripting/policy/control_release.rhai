// Setpoints written when a session gives up control of a vessel.
//
// The engine releases the holds of the session and writes nothing else. This
// policy parks a vessel that has a brake: the brake goes on and the drive
// commands return to their authored rest values, so a vehicle its driver leaves
// stays where it is. A vessel that another session already claimed, or that its
// autopilot drives, keeps its present setpoints.
//
// ctx: #{ target, claimed, inputs, rest }. `inputs` holds the present value and
// `rest` the authored rest value of each command input. The result maps input
// names to setpoints; an empty map writes nothing.
fn release_setpoints(ctx) {
    if ctx.claimed { return #{}; }
    if "autopilot_enable" in ctx.inputs && ctx.inputs.autopilot_enable > 0.5 { return #{}; }
    if !("brake" in ctx.rest) { return #{}; }
    let setpoints = #{brake: 1.0};
    if "throttle" in ctx.rest { setpoints.throttle = ctx.rest.throttle; }
    if "steer" in ctx.rest { setpoints.steer = ctx.rest.steer; }
    setpoints
}
