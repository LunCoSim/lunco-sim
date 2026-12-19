//! Lesson 3 — Compile & Run. Interactive vs Fast Run, and live inputs.

fn steps() {
    [
        #{ anchor: "",                            focus: (),                     title: "Compile and run",      body: "The CascadedRCFilter model is open. Press Next to learn the two run modes." },
        #{ anchor: "model_view.compile_buttons",  focus: (),                     title: "Choose a run mode",      body: "Click Run for interactive stepping and live inputs. Click Fast Run to integrate from 0 to `t_end` in the background." },
        #{ anchor: "panel.modelica_inspector",    focus: "modelica_inspector",   title: "Change a live input",        body: "During Run, select an input in Model State and drag its slider. Watch the signal change. Parameters stay part of the model configuration." },
        #{ anchor: "panel.modelica_plot",         focus: (),        title: "Read the result",      body: "Select a signal in Graphs while Run is active. Then use Fast Run and compare the complete trajectory." },
        #{ anchor: "",                            focus: (),                     title: "Choose the right run",         body: "Use interactive Run to inspect live inputs. Use Fast Run for a complete trajectory. Before continuing, explain which mode fits your next experiment." },
    ]
}

fn on_start(me, ctx) {
    cmd("OpenClass", #{ qualified: "CascadedRCFilter" });
    this.i = 0;
    coach_step(steps(), 0);
}

fn on_event(me, evt, ctx) {
    if tutorials::navigation(evt, ctx) { return; }
    this = tutorials::tour_event(this, evt, steps(), ctx);
}
