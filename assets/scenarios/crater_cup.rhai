// Crater Cup challenge and camera controls. The gate sensors report live entrants.
import "lunco://scripting/tools/engineering_units" as engineering_units;
const SCOUT = "/World/Scout";
const COMET = "/World/Comet";
const LINE = "/World/Works/PackingLine";
const MAST = "/World/Scout/Turret/Head/MastCam";

fn simulation_dependencies(me, ctx) {
    let scout = find_path(SCOUT);
    let comet = find_path(COMET);
    let reads = [find_path("/World/Avatar"),find_path("/World/HopperLander"),find_path("/World/RelayPlant")];
    for name in ["Scout","Comet","Miner","Tailings","Tanker","Works","Court","Sample1","Sample2","Sample3"] {
        let body = find_path("/World/"+name);
        reads += [body] + vessel_descendants(body);
    }
    #{ modelica_entities: [scout, comet, find_path(LINE)], entity_reads: reads,
       entity_writes: [scout, comet, find_path(LINE), find_path(SCOUT + "/PanJoint")],
       query_reads: ["InspectSignalGrid", "ListTelemetryChannels"], required_inputs: [] }
}

fn required(result) {
    if cmd_refused(result) { throw "Crater Cup: " + result.to_string(); }
}

// A camera the user picked, with a dashboard button or by taking a vehicle. It is
// the user's choice, so it applies while the user holds the viewport. An
// unattended run has no user, and its launch camera keeps the viewport.
fn show_camera(path) {
    required(if is_unattended() { set_camera(path) } else { cmd("SetUserCamera", #{name: path}) });
}

fn button(id, label) { #{id: "cup." + id, label: label, enabled: true} }

// Each readout and plot reads the same plant, vehicle or press signal.
fn station(path) {
    let segments = path.split("/");
    if segments.len()<3 || segments[1]!="World" {return "";}
    switch segments[2] {
        "ProductTank0"=>"Hydrogen receiver", "ProductTank1"=>"Oxygen receiver",
        "SolarField"=>"Photovoltaic field", "BatteryBank"=>"Battery bank",
        "Quarry" | "MineFace"=>"Ice quarry", "SpoilYard" | "SpoilTip"=>"Spoil bank",
        "LandingApron" | "TransferRack" | "HopperLander"=>"Kestrel",
        "Works"=>"Sample press", "Miner"=>"Auger", "Tanker"=>"Dewar", "Tailings"=>"Mule",
        "Scout"=>"Scout", "Comet"=>"Comet",
        "PolarWorks"=>if path.contains("Hydrogen") {"Hydrogen receiver"} else if path.contains("Oxygen") {"Oxygen receiver"} else {"Refinery"},
        "OreIntake" | "ResidueBay"=>"Refinery", "LoadPoint" | "ServicePoint"=>"Dewar",
        "Court"=>"Sprint and sample course", "Sample1" | "Sample2" | "Sample3"=>"Survey sample",
        "FieldStation"=>"Field station", "MineRoad" | "FuelRoad" | "ResidueRoad"=>"Haul road",
        "CraterRim" | "Ejecta"=>"Crater geology", _=>""
    }
}
fn signals_for(station) {
    switch station {
        "Hydrogen receiver"=>[["h2_kg","Hydrogen"],["h2_kpa","Absolute pressure"],["h2_temp_k","Gas temperature"]],
        "Oxygen receiver"=>[["o2_kg","Oxygen"],["o2_kpa","Absolute pressure"],["o2_temp_k","Gas temperature"]],
        "Battery bank"=>[["battery_kwh","Stored energy"],["battery_w","Charging power"],["bus_v","DC bus"]],
        "Photovoltaic field"=>[["field_w","Field output"],["cell_temp_k","Cell temperature"]],
        "Ice quarry"=>[["stock_ore_kg","Mine stock"],["received_kg","Delivered feed"]],
        "Spoil bank" | "Mule"=>[["tail_cargo_kg","On truck"],["dumped_kg","Spoil bank"]],
        "Auger"=>[["cargo_kg","Icy feed aboard"],["feed_kg","Retort feed"]],
        "Dewar"=>[["tender_h2_kg","Hydrogen aboard"],["tender_o2_kg","Oxygen aboard"]],
        "Kestrel"=>[["fuel_kg","Onboard fuel and oxidizer"],["thrust_n","Main thrust"]],
        "Refinery"=>[["process_w","Process power"],["water_kg","Recovered water"]],
        _=>[]
    }
}
// The unit a signal is stored in and the unit its producer declares for
// display (Modelica `displayUnit`), or () before the producer publishes them.
fn channel_units(entity, name) {
    for channel in query("ListTelemetryChannels", #{name: name}).channels {
        if channel.source == entity && channel.unit != () { return [channel.unit, channel.display_unit]; }
    }
    ()
}
fn unit_symbol(unit) {
    let symbol = unit;
    symbol.replace(".", "·");
    symbol
}
// Present a value in its display unit, converted through the shared UCUM
// catalog. A signal whose producer has not published its unit has none.
fn presented(entity, name, value) {
    let units = channel_units(entity, name);
    if units == () { return (); }
    let target = if units[1] == () { units[0] } else { units[1] };
    let converted = engineering_units::convert_ucum(value, units[0], target);
    if converted == () { throw "Crater Cup: " + name + " cannot be presented in " + target + " from " + units[0]; }
    [converted, unit_symbol(target)]
}
// Plot units for a signal: its display unit first, then every compatible
// catalog unit, so the plot's unit picker can switch between them.
fn plot_units(entity, name) {
    let units = channel_units(entity, name);
    if units == () { return []; }
    let offered = [];
    for unit in engineering_units::plot_units(units[0], units[1]) {
        offered.push(#{symbol: unit_symbol(unit.symbol), scale: unit.scale, offset: unit.offset});
    }
    offered
}
fn readout(s) {
    let id=s.inspection;
    let traces=signals_for(id);
    if traces.is_empty() {
        return switch id {
            "Sprint and sample course"=>"Comet races through the amber gate. Scout pushes samples through the low gate.",
            "Survey sample"=>"Push the sample through the low gate with Scout.",
            "Field station"=>"Survey habitat and equipment shelter.",
            "Haul road"=>"Reflector posts mark the autonomous haul lanes.",
            "Crater geology"=>"Breccia and ejecta beyond the vehicle course.",
            "Sample press"=>"Select the packing line to operate the solar press.",
            _=>id
        };
    }
    let text=id+" · ";
    for t in traces {
        let plant=s.subjects["overview"];
        let v=get(plant,t[0]);
        if v==() {return id+" · instruments starting";}
        let shown=presented(plant,t[0],v);
        if shown==() {return id+" · instruments starting";}
        let label=if ["Hydrogen receiver","Oxygen receiver","Photovoltaic field","Battery bank","Kestrel","Refinery"].contains(id) {""}
            else {t[1]+" "};
        text+=label+((shown[0]*100.0).round()/100.0)+" "+shown[1]+"   ";
    }
    text.trim();
    text
}
fn refresh_inspection(me) {
    if this.mode=="overview" && this.inspection!="" {
        this.publish_hint(readout(this));
    }
    true
}
fn task(me,ctx) {forever(seq([wait(0.75),once(Fn("refresh_inspection"))]))}

fn publish_hint(text) {
    if text == this.last_hint { return; }
    hint(text);
    this.last_hint = text;
}

fn dashboard() {
    let actions = [];
    let text = switch this.mode {
        "scout" => {
            let count = this.scored.len().to_string() + "/" + this.samples.len();
            if this.scored.len() == this.samples.len() {
                "Scout · " + count + " recovered · Return to the avatar to start a new heat."
            } else if this.alternate {
                "Scout · " + count + " · Push the balls through the low gate."
            } else {
                "Scout · " + count + " · Aim at a ball · Tilt " + input_hint("auxiliary_1") + "/" + input_hint("auxiliary_2")
                    + " · Pan " + input_hint("auxiliary_3") + "/" + input_hint("auxiliary_4")
            }
        },
        "mine" => "Auger · Icy regolith to the retort",
        "tail" => "Mule · Dry tailings to the spoil bank",
        "fuel" => "Dewar · Hydrogen and oxygen to Kestrel",
        "lander" => "Kestrel · Thrust " + input_hint("thrust") + " · Tilt " + input_hint("forward") + "/"
            + input_hint("backward") + "/" + input_hint("left") + "/" + input_hint("right")
            + " · Yaw " + input_hint("yaw_left") + "/" + input_hint("yaw_right"),
        "comet" => if this.time != () { "Comet · Finish in " + this.time + " s" }
                   else if this.start_time != () { "Comet · Sprint clock running" }
                   else { "Comet · Jump the ramp and cross the amber gate." },
        "works" => if !this.sunward { "Solar works · Aim the array at the Sun and watch the power plot." }
                   else if !this.running { "Solar works · Start the press to pack 2 kg samples." }
                   else { "Solar works · Watch packed mass rise as the hopper empties." },
        _ => this.phase + if !this.started { " · Double-click Scout to collect samples or Comet to race." } else { "" }
    };
    if this.mode == "overview" {
        if this.inspection!="" {text=readout(this);actions.push(button("clear","Close info"));}
        actions.push(button("pad", if this.pad_view { "Avatar view" } else { "Pad camera" }));
        actions.push(button("graph", if this.plots_visible { "Hide plots" } else if !signals_for(this.inspection).is_empty() { "Object plots" } else { "Plant plots" }));
        if this.started { actions.push(button("reset", "New heat")); }
    } else {
        if this.mode == "scout" && !this.alternate { actions.push(button("photo","Take photo")); }
        if this.mode == "works" {
            actions.push(button("tilt", if this.sunward { "Lay flat" } else { "Aim at Sun" }));
            actions.push(button("line", if this.running { "Stop press" } else { "Start press" }));
        }
        if this.mode == "scout" {
            actions.push(button("camera", if this.alternate { "Mast cam" } else { "Survey cam" }));
        } else if this.mode == "works" {
            actions.push(button("camera", if this.alternate { "Array cam" } else { "Press cam" }));
        }
        actions += [button("graph", if this.plots_visible { "Hide plots" } else { "Plots" }),
                    button("overview","Avatar view")];
    }
    this.publish_hint(text);
    guided_hud_actions("tutorials","action",actions);
}

fn select_camera(mode, alternate) {
    let path = switch mode {
        "scout" => if alternate { SCOUT + "/SurveyCam" } else { MAST },
        "mine" => "/World/Miner/DeckCam",
        "tail" => "/World/Tailings/DeckCam",
        "fuel" => "/World/Tanker/DeckCam",
        "works" => if alternate { "/World/PressCam" } else { "/World/WorksCam" },
        _ => "/World/Avatar"
    };
    show_camera(path);
}

fn show_instruments(s) {
    if !s.plots_visible {
        required(cmd("ActivatePerspective", #{id:"sandbox_view"}));
        return;
    }
    let traces = switch s.mode {
        "scout" => [["linear_speed","Rover speed"],["bus_power","Drive power"]],
        "comet" => [["linear_speed","Road speed"],["position.y","Chassis height"]],
        "overview" => [["process_w","Refinery power"],["split_kg","Water split"]],
        "mine" => [["cargo_kg","Icy feed aboard"],["feed_kg","Retort feed"]],
        "tail" => [["tail_cargo_kg","Tailings aboard"],["dumped_kg","Spoil bank"]],
        "fuel" => [["tender_h2_kg","Hydrogen aboard"],["tender_o2_kg","Oxygen aboard"]],
        "lander" => signals_for("Kestrel"),
        "works" => [["solar_w","Array output"],["packed_kg","Packed regolith"]],
        _ => { throw "Unknown Crater Cup subject"; }
    };
    let object_traces=signals_for(s.inspection);
    if s.mode=="overview" && !object_traces.is_empty() {traces=object_traces;}
    let signals = [];
    let owner = if ["mine","tail","fuel","lander"].contains(s.mode) { s.subjects["overview"] } else { s.subjects[s.mode] };
    for trace in traces {
        signals.push(#{target_gid:owner, signal:trace[0], caption:trace[1], units:plot_units(owner,trace[0])});
    }
    required(cmd("ConfigureSignalGrid", #{grid:1,title:if s.mode=="overview" && !object_traces.is_empty() {s.inspection} else {s.mode},signals:signals,columns:1,sync_time_axes:true}));
    required(cmd("ActivatePerspective", #{id:"twin/instruments"}));
    emit("crater_cup.graph_opened", s.mode);
}

fn inspect_station(name) {
    let was_visible = this.plots_visible;
    this.inspection = name;
    this.plots_visible = !signals_for(name).is_empty();
    if was_visible || this.plots_visible { show_instruments(this); }
    this.dashboard();
}

// Scene picking and the View → HUD controls menu both commit to the local session registry.
fn sync_subject() {
    let local = local_session_id();
    let mode = "overview";
    if local != () {
        for name in ["scout","comet","works","mine","tail","fuel","lander"] {
            if owner_of(this.subjects[name]) == local { mode = name; break; }
        }
    }
    if ["mine","tail","fuel"].contains(mode) {
        required(cmd("ReleaseControlSource",#{source:find_path("/World/Avatar")}));
        this.inspect_station(switch mode {"mine"=>"Auger","tail"=>"Mule",_=>"Dewar"});
        return;
    }
    if mode == this.mode { return; }
    this.inspection="";
    this.mode = mode;
    this.pad_view = false;
    this.plots_visible = true;
    this.started = true;
    if !this.drive_hint_seen && (mode == "scout" || mode == "comet") {
        notify_kind("Drive " + input_hint("forward") + " / " + input_hint("backward")
                  + "    Steer " + input_hint("left") + " / " + input_hint("right")
                  + "    Brake " + input_hint("brake"), "info");
        this.drive_hint_seen = true;
    }
    this.alternate = false;
    // Comet and Kestrel use the avatar's follow rig from normal possession.
    select_camera(mode, false);
    show_instruments(this);
    this.dashboard();
}

fn on_start(me, ctx) {
    this.phase = "Landing approach";
    this.pad_view = false;
    this.plots_visible = !is_unattended();
    this.scored = [];
    this.start_time = ();
    this.time = ();
    this.grid_read = ();
    this.mode = "overview";
    this.sunward = false;
    this.running = true;
    this.started = false;
    this.drive_hint_seen = false;
    this.inspection=""; this.last_hint="";
    for event in ["scene.activate","crater_relay.phase","cmd:AcquireControl","cmd:ReleaseControlSource",
                  "cmd:ReleaseControlClaim","SENSOR_ENTER","crater_cup.graph_opened","tutorial.action","query_answered"] {subscribe(event);}
    this.subjects = #{mine:find_path("/World/Miner"),tail:find_path("/World/Tailings"),fuel:find_path("/World/Tanker"),
        lander:find_path("/World/HopperLander"),scout:find_path(SCOUT),comet:find_path(COMET),
        works:find_path(LINE),overview:find_path("/World/RelayPlant")};
    this.alternate = false;
    this.samples = [];
    for name in ["Sample1","Sample2","Sample3"] { this.samples.push(find_path("/World/" + name)); }
    this.goal = find_path("/World/Court/Goal/Trigger");
    this.start = find_path("/World/Court/TimingBeam");
    this.finish = find_path("/World/Court/Finish/Trigger");
    if !is_unattended() {
        // The plain view and the live plots: the dashboard's buttons serve both.
        required(hud_perspectives(["sandbox_view", "twin/instruments"]));
        required(set_camera("/World/Avatar"));
        show_instruments(this);
    }
    this.dashboard();
}

fn on_event(me, evt, ctx) {
    if evt.name=="scene.activate" && evt.value["button"]=="primary"
        && evt.value["scene_interaction_mode"]=="simulation" && this.mode=="overview" {
        let path=evt.value["hit_path"];
        if path==() {path=evt.value["target_path"];}
        if path==() {return;}
        let name = station(path);
        if name != "" { this.inspect_station(name); }
        return;
    }
    if evt.name == "crater_relay.phase" {
        this.phase = switch evt.value {
            "Approach" => "Kestrel descending",
            "Waiting" => "Surface operations · Kestrel on pad",
            "Manual" => "Kestrel under pilot control",
            "Return" => "Kestrel returning to the pad",
            _ => "Kestrel lifting off"
        };
        if this.mode == "overview" { this.dashboard(); }
        return;
    }
    if ["cmd:AcquireControl","cmd:ReleaseControlSource","cmd:ReleaseControlClaim"].contains(evt.name) {
        if !is_unattended() { this.sync_subject(); }
        return;
    }
    if sensor_entered(evt,this.goal) || sensor_entered(evt,this.finish) || sensor_entered(evt,this.start) {
        let entrant = evt.value.to_int();
        let owner = parent(entrant);
        if evt.source == this.goal {
            for sample in this.samples {
                if (entrant == sample || owner == sample) && !this.scored.contains(sample) {
                    this.scored.push(sample);
                    emit("crater_cup.sample_recovered", sample);
                    notify_kind("Sample recovered!  " + this.scored.len() + " / " + this.samples.len(),"success");
                    this.dashboard();
                }
            }
        } else if entrant == find_path(COMET) || owner == find_path(COMET) {
            if evt.source == this.start && this.start_time == () {
                this.start_time = clock_snapshot().world_sim_s;
                this.dashboard();
            } else if evt.source == this.finish && this.start_time != () && this.time == () {
                this.time = ((clock_snapshot().world_sim_s - this.start_time) * 100.0).round() / 100.0;
                emit("crater_cup.finish_seconds", this.time);
                notify_kind("Finish!  " + this.time + " seconds", "success");
                this.dashboard();
            }
        }
        return;
    }
    if evt.name == "crater_cup.graph_opened" && this.plots_visible && evt.value == this.mode {
        // The window serves the grid's plot identities.
        this.grid_read = request_query("InspectSignalGrid", #{});
        return;
    }
    if evt.name == "query_answered" && evt.value == this.grid_read {
        this.grid_read = ();
        let answer = query_answer(evt.value);
        if answer.ok != true { throw "InspectSignalGrid failed: " + answer; }
        for grid in answer.data.grids {
            if grid.grid != 1 { continue; }
            for plot in grid.plots {
                required(cmd("ConfigureLinePlot", #{plot:plot, line_width:2.0, text_size:13.0,
                    show_controls:false, show_legend:false, show_latest_value:true, time_window_s:20.0}));
            }
        }
        return;
    }
    if evt.name != "tutorial.action" { return; }
    switch evt.value {
        "cup.clear" => { this.inspect_station(""); return; },
        "cup.pad" => {
            if this.mode != "overview" { return; }
            this.pad_view = !this.pad_view;
            show_camera(if this.pad_view { "/World/PadCam" } else { "/World/Avatar" });
        },
        "cup.photo" => {
            if this.mode == "scout" && !this.alternate { required(photo()); }
            return;
        },
        "cup.reset" => { required(cmd("RestartScene", #{})); return; },
        "cup.camera" => {
            if this.mode != "scout" && this.mode != "works" { return; }
            this.alternate = !this.alternate;
            select_camera(this.mode, this.alternate);
        },
        "cup.tilt" => {
            if this.mode != "works" { return; }
            let angle = if this.sunward { 0.0 } else { 0.907571211 };
            required(cmd("SetPorts", #{target: find_path(LINE), writes:[["target_tilt",angle]]}));
            this.sunward = !this.sunward;
        },
        "cup.line" => {
            if this.mode != "works" { return; }
            let enable = if this.running { 0.0 } else { 1.0 };
            required(cmd("SetPorts", #{target: find_path(LINE), writes:[["line_enabled",enable]]}));
            this.running = !this.running;
        },
        "cup.graph" => {
            this.plots_visible = !this.plots_visible;
            show_instruments(this);
        },
        "cup.overview" => {
            required(cmd("ReleaseControlSource", #{source:find_path("/World/Avatar")}));
            return;
        },
        _ => { return; }
    }
    this.dashboard();
}
