//! A scenario whose only subscription names an event and its source hears that
//! event from that source, and nothing else.

const TEST_KIND = "headless";

fn on_start(me, ctx) {
    this.heard = [];
    this.ticks = 0;
    subscribe_from("wanted", me);
}

fn on_event(me, evt, ctx) {
    this.heard.push(evt.name + ":" + evt.value);
}

fn on_tick(me, ctx) {
    this.ticks += 1;
    if this.ticks == 1 {
        emit("unwanted", 1);
        emit("wanted", 2);
        emit("unwanted", 3);
    }
    if this.ticks == 10 {
        report_verdict([
            t_true(this.heard == ["wanted:2"],
                "a source-scoped subscription let another event through, or lost its own: " + this.heard),
        ], "EVENT SOURCE FILTER", "EVENT_SOURCE_FILTER");
    }
}
