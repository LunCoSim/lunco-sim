// Application-owned workflow for authorized intents. Rust validates and
// executes the resulting plan under one global resource budget.
fn prepare_step(force) {
    #{kind:"prepare", force:force}
}

fn acquire_step(request, all_sources) {
    let ids = [];
    let inputs = request.inputs;
    for source in inputs {
        let missing = source.state != "ready";
        if all_sources || missing {
            ids.push(source.id);
        }
    }
    #{kind:"acquire", sources:ids}
}

fn request_steps(request) {
    let remaining = request.remaining;
    if remaining != () { return remaining; }
    let intent = request.intent;
    if intent == "prepare" { return [prepare_step(request.force)]; }
    if intent == "acquire" { return [acquire_step(request, true)]; }
    if intent != "obtain" { throw "Unknown dataset request intent: " + intent; }
    let steps = [];
    let processed = request.processed;
    let ready = request.inputs_ready;
    if !processed || !ready {
        let acquire = acquire_step(request, !processed);
        steps.push(acquire);
    }
    if processed { steps.push(prepare_step(false)); }
    steps
}

fn dataset_plan(facts) {
    let required = [];
    let optional = [];
    for request in facts.requests {
        let steps = request_steps(request);
        let priority = if request.required_for_scene {"required"} else {"background"};
        let id = request.id;
        let planned = #{id:id, priority:priority, steps:steps};
        if request.required_for_scene { required.push(planned); } else { optional.push(planned); }
    }
    for job in optional { required.push(job); }
    required
}
