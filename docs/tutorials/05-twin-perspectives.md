# Ship a task perspective with a Twin

A perspective assembles registered engineering views around a task. It shares
its Twin's documents, signals and simulation. Personal rearrangements are saved
in the existing local workspace store; the Rhai defaults travel with the Twin.

The simulator's Analyze task keeps the live scene in the center and Graphs
below it, with Telemetry on the left and Ports on the right. Its graph remains
in the bottom dock when reopened. View → Reset Layout reapplies this placement.

## Keep your place

The **Twin** panel starts with the active Twin's files. Its selector opens
Libraries or a specialist view such as Modelica or Scene files, one
at a time. Changing views clears the filter. The **…** menu offers Open Twin,
Recent Twins and Find file. View can reopen the Twin panel.

Opening a USD file opens an editing preview. Use Scenarios to load a different
world. Hover a document tab for its source and purpose, or right-click it and
choose **Reveal in Twin** to locate the exact file.

Use Ctrl/Cmd+P to find files, scenes or library sources. Ctrl/Cmd+Shift+P finds
panels and perspectives. Alt+Left/Right visits document history; View also
provides Find files, Back and Forward.

## Discover the available views

In a production session with API access, query `InspectWorkbench`. Its `panels`
list gives exact singleton ids; `instance_panels` gives instance kinds and any
canonical instance published by their owner. Do not guess a document id or
allocate a visualization by inventing a number. The same facts are supplied to
the perspective policy whenever capabilities, policy bindings, active document,
Twin, scene generation or mounted payload change. `scene_mounted` distinguishes
a mounted USD payload from a committed Clear with an empty viewport.

## Add a Twin policy

Create `policy/index.toml` inside the Twin:

```toml
kind = "lunco.policy.v1"
scope = "twin"

[startup]
source = "perspectives.rhai"
entry = "install"

[[policies]]
hook = "workbench.perspectives.twin"
source = "perspectives.rhai"
entry = "assemble"
skip_when_hook_unavailable = true
```

Create `policy/perspectives.rhai`:

```rhai
fn install(policies) {
    let order = [];
    for policy in policies {
        order.push(install_manifest_policy(policy.hook, policy.entry, policy.source,
            policy.policy_file, policy.deterministic, policy.required));
    }
    order
}

fn assemble(facts) {
    let available = [];
    for panel in facts.panels { available.push(panel.id); }
    if !("telemetry_browser" in available) || !("port_inspector" in available) {
        return [];
    }
    let plot = ();
    for panel in facts.instance_panels {
        if panel.id == "modelica_plot" && panel.canonical_instance != () {
            let kind = panel.id;
            let instance = panel.canonical_instance;
            plot = #{ kind: kind, instance: instance, slot: "center" };
        }
    }
    if plot == () { return []; }
    let study = #{
        id: "power-study", title: "⚡ Power study", interaction: "editor",
        description: "Compare this Twin's power signals in Graphs and inspect their current values in Ports.",
        left: ["telemetry_browser"], right: ["port_inspector"],
        instances: [plot],
    };
    [study]
}
```

The policy decides which capabilities its task needs. Return no definition when
those capabilities are unavailable. Referencing an unknown panel rejects that
scope's complete plan and reports the exact missing id; it does not create a
placeholder panel or crash the simulation.

A Twin can also bring its own panel. Declare an HTML surface with `panel`
placement in its runtime UI manifest, then name its id in a slot like any other
panel; see [HTML dock panels](../architecture/runtime-authored-ui.md#html-dock-panels).

The owner prefixes local ids with `twin/`: select this task using
`ActivatePerspective { id: "twin/power-study" }`, or **View → Perspectives**.

For a graph over the scene, place that exact instance in `floating` instead of
`instances`. An empty center keeps the scene full size without a viewport tab
header:

```rhai
let kind=plot.kind; let instance=plot.instance;
let host=#{kind:kind, instance:instance, corner:"bottom_left",
           width:880, height:400, inset:24};
#{ id:"power-overlay", title:"◈ Power over scene", interaction:"editor",
   description:"Read the actual native power trace beside the running vehicle.",
   restore:false, scene_visible:true,
   floating:[host] }
```

This shows the same plot tab over the scene, with its real samples, axes and
zoom. It does not duplicate a plot or draw a second chart. Configure graph-only
typography and hidden controls through `ConfigureLinePlot`, and open the
plot's options with `ShowPlotOptions`; the floating host
does not change application UI scale. Singleton diagrams use `panel` instead
of `kind` and `instance`. Return to the ordinary graph/model perspective for
editing, or choose **View → Reset Layout** to restore authored placement.
To make it the authored starting task, set this existing field in `twin.toml`:

```toml
default_perspective = "twin/power-study"
```

A personal saved perspective or explicit launch selection takes precedence.
**View → Reset Layout** reapplies the current admitted policy definition.
**Help → Perspective help** uses its description. Opening another Twin retires
its definitions, cached docks and unfinished policy work before reusing names.

For same-session iteration, use the existing `bind_policy(id, entry, source)`
API from the correct application or Twin execution scope. The installed hook
revision triggers recomposition. Source/manifest reload and policy retirement
use the existing policy lifecycle; changing a file alone is not evidence that
a new implementation was installed. Check `policy_status()`, `list_hooks()`
and `InspectWorkbench`.

The [workbench contract](../architecture/11-workbench.md#dynamic-assembly-and-twin-policies)
lists fields, defaults, bounds, worker context and validation. Application
layouts use the same schema in
`assets/scripting/policy/workbench_perspectives.rhai`.

## Verify the task

Open the Twin in an owned production session. Require its exact perspective id
in `InspectWorkbench`, activate it, and inspect the screenshot and current
docked panels. Use `OpenTab` / `CloseTab` with the discovered `kind` and
`instance` to open or retire an instance through the public command bus.
Rearrange a panel, switch away and back, and verify preservation;
then reset to check the new defaults. Exercise a missing-panel negative policy
and Twin A → B → A. A policy return value alone does not prove materialization.
