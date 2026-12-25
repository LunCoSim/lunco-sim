//! Read requirement coverage, evidence, and mapped test results in the Editor.
//! Uses the active Twin and the shared guided-tour command lifecycle.

fn steps() {
    [
        #{ anchor: "", focus: (), title: "SysML requirements", body: "Start this tour with a Twin open that has SysML sources. It explains the panels and changes nothing: no test runs and no source is edited." },
        #{ anchor: "panel.sysml_requirements", focus: "sysml_requirements", title: "Find a requirement", body: "The table lists the requirements of the model. Definitions adds the reusable ones. Type part of a name, statement, file or test to search. Click a row to see everything about it in Requirement Details." },
        #{ anchor: "panel.sysml_requirements", focus: "sysml_requirements", title: "Narrow the list down", body: "The first selection leaves only some requirements in the list, such as those without a formal criterion or with failed tests, and says how many there are. The second one orders the list. Passed first puts requirements with passing evidence at the top." },
        #{ anchor: "panel.sysml_requirements", focus: "sysml_requirements", title: "Read the status", body: "VERIFIED means the source has no errors, a formal criterion exists, and the current evidence and all linked tests pass. INCOMPLETE means some of that is missing; it is not a failure. FAILED means a check or a test failed. INCONCLUSIVE, ERROR and STALE keep uncertainty, evaluation errors and outdated results visible. This does not imply full KerML execution." },
        #{ anchor: "panel.sysml_requirements", focus: "sysml_requirements", title: "Tell evidence from tests", body: "Evidence is what structured checks said about a requirement. Tests are the scene runs linked to it. One test can verify several requirements. NO VERIFY means that no verification has a verify link to the requirement; NO RUNNER means that twin.toml maps no scene to a linked verification." },
        #{ anchor: "panel.sysml_requirements", focus: "sysml_requirements", title: "Run tests", body: "Run all tests runs each mapped test once, one after another, in a scene without a window. Save the SysML sources first, because tests read the saved files. Problems of the sources and of the test setup are listed above the table; click one to open the source at its line." },
        #{ anchor: "panel.sysml_requirement_details", focus: "sysml_requirement_details", title: "Inspect one requirement", body: "Read the statement, the formal criterion, the subjects, what satisfies it, its tests and every piece of evidence. Rest the pointer on a status for its meaning. Buttons open the source or show a related element with its parameters. Missing links are shown as missing." },
        #{ anchor: "panel.lunco.workbench.twin_browser", focus: "lunco.workbench.twin_browser", title: "Look through the model", body: "Choose SysML model in the Twin panel to see packages, parts, ports and connections, one inside another. Click an element for its details; double-click it to open its source." },
    ]
}

fn on_start(me, ctx) {
    this.i = 0;
    coach_step(steps(), this.i);
}

fn on_event(me, evt, ctx) {
    if tutorials::navigation(evt, ctx) { return; }
    this = tutorials::tour_event(this, evt, steps(), ctx);
}
