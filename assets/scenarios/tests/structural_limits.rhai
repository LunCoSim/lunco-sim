// Crash arrest, contact impulse caps, contact reports and joint breaking.
const TEST_KIND="headless";
fn bodies() {["Crasher","Passenger","Lander","Fragile","Absorber","Pressed","Capped","Hammer","LateHammer","Towed","Craft","FlapA","FlapB"]}
fn simulation_dependencies(me,ctx) {
    let ids=[];
    for name in bodies() {ids.push(find_path("/World/"+name));}
    #{modelica_entities:[],entity_reads:ids,entity_writes:[],query_reads:["QueryPhysicsState"],required_inputs:[]}
}
fn on_start(me,ctx) {
    this.start=sim_tick();this.done=false;
    this.crashes=#{};this.reports=#{};this.broken=0;this.paused=#{};this.internal=[];
    this.ids=#{};this.stopping=#{Lander:0,Capped:0};
    for name in bodies() {this.ids[name]=find_path("/World/"+name);}
    subscribe("physics.crash");subscribe("physics.contact-report");
    subscribe("physics.joint-broken");subscribe("physics.internal-impact");subscribe("simulation-object-paused");
}
fn name_of(ids,source) {
    for name in ids.keys() {if ids[name]==source {return name;}}
    "?"
}
fn on_event(me,evt,ctx) {
    let name=name_of(this.ids,evt.source);
    if evt.name=="physics.crash" {
        this.crashes[name]=if name in this.crashes {this.crashes[name]+"|"+evt.value} else {evt.value};
    } else if evt.name=="physics.contact-report" {
        this.reports[name]=if name in this.reports {this.reports[name]+1} else {1};
    } else if evt.name=="physics.internal-impact" {
        this.internal.push(evt.value);
    } else if evt.name=="physics.joint-broken" {
        this.broken+=1;
    } else if evt.name=="simulation-object-paused" && evt.value.contains("structural-crash") {
        this.paused[name]=true;
    }
}
fn xpos(ids,name) {world_pos(ids[name])[0]}
fn on_tick(me,ctx) {
    if this.done {return;}
    // Count the ticks each body spends at the wall still moving into it: an
    // uncapped contact stops it at once, a capped one only bit by bit.
    for name in ["Lander","Capped"] {
        let state=query("QueryPhysicsState",#{id:this.ids[name]});
        if xpos(this.ids,name)>2.35 && state.linear_velocity_mps[0]>0.2 {this.stopping[name]+=1;}
    }
    if sim_tick()-this.start<90 {return;}
    this.done=true;
    let c=this.crashes;
    print("STRUCTURAL LIMITS crashes="+c+" reports="+this.reports+" broken="+this.broken+" paused="+this.paused
        +" internal="+this.internal+" craft="+xpos(this.ids,"Craft")+" stopping="+this.stopping+" x: crasher="+xpos(this.ids,"Crasher")+" lander="+xpos(this.ids,"Lander")+" capped="+xpos(this.ids,"Capped")+" towed="+xpos(this.ids,"Towed"));
    report_verdict([
        t_true(c.keys().len()==3 && "Crasher" in c && "Fragile" in c && "Absorber" in c,
            "only the three impacts beyond a limit crash"),
        t_true("Crasher" in c && c["Crasher"].contains("scene's impact speed of 10.0 m/s")
            && c["Crasher"].contains("2 bodies stopped") && !c["Crasher"].contains("|"),
            "a fast body crashes once, by the scene's speed, with the body jointed to it"),
        t_true("Fragile" in c && c["Fragile"].contains("authored impact speed of 3.0 m/s"),
            "an authored impact speed wins over the scene's"),
        t_true("Absorber" in c && c["Absorber"].contains("12.5 J beyond the 10.0 J the structure absorbs"),
            "an impact beyond the authored energy crashes"),
        t_true("Crasher" in this.paused && "Fragile" in this.paused && "Absorber" in this.paused,
            "every crashed object is paused"),
        t_true(xpos(this.ids,"Crasher")>2.15 && xpos(this.ids,"Crasher")<2.3,
            "the crashed body is arrested at the wall, neither through it nor bounced"),
        t_true(xpos(this.ids,"Lander")>2.35 && xpos(this.ids,"Lander")<2.45, "a slow body lands at the wall"),
        t_true("Pressed" in this.reports && this.reports["Pressed"]==1 && this.reports.keys().len()==1,
            "a contact above its report threshold is reported once"),
        t_true(this.stopping["Lander"]<=1 && this.stopping["Capped"]>=5,
            "a capped contact stops the body over several steps, an uncapped one at once"),
        t_true(this.broken==1 && xpos(this.ids,"Towed")>0.5, "an overloaded joint breaks once and frees its body"),
        t_true(this.internal.len()==1 && this.internal[0].contains("Flap"),
            "two parts of one craft that hit each other are reported once: "+this.internal),
        t_true(!("Craft" in this.paused) && xpos(this.ids,"Craft")>25.0,
            "the craft flies on after its own parts hit each other: x="+xpos(this.ids,"Craft")),
    ],"Structural limits","STRUCTURAL_LIMITS");
}
