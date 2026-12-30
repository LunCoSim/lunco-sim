// A scene of another Twin runs this script, and it still finds the files beside it.
import "./masses" as masses;

fn on_event(me, evt, ctx) {
    if evt.name == "CREW_CALL" { emit("CREW_ANSWER", masses::DRY_KG); }
}
