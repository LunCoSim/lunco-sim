// @peer both
// @timing presentation
// Twin navigation: one way to move around any Twin and to work with its vehicles, at three levels.
//
//   Plan view (the default)  LunCoSim's pivot camera used like a city builder, mouse only. The left drag does what the
//                            tool says; a key chooses the tool:
//                              M  Move: drag pans over the ground
//                              R  Rotate: drag turns the view and tilts it
//                              T  Send: click the ground to send the selected vehicle there
//                            The wheel zooms toward the pointer; a right drag turns and a middle drag pans on mice
//                            that have them. A click on a vehicle selects it, a double click on it drives it, a
//                            double click on the ground flies there.
//   3D view (C)              free flight with the avatar's own controls. C again returns to the plan view.
//   Driving                  a possessed vehicle takes the keyboard (the vehicle's controls); the cancel key
//                            (Backspace or Escape by default) leaves it and the view returns to where it was.
//
// A sent vehicle steers itself: a vehicle whose drive law has the autopilot ports (autopilot_enable,
// autopilot_target_x/z) gets one waypoint and its Modelica law drives it; one without them is driven toward the point
// by the generic navigation bridge (nav_to) each tick. A vehicle with neither takes no orders and says so.
//
// The simple interface has one button for all of this: it drives the selected vehicle, or the nearest rover that nobody
// has, and while driving it leaves the vehicle.
//
// In a network session every computer runs this program for its own user: the view, the selection and driving are
// theirs. Orders are the host's: a program asks it (navigation.send, navigation.stop), the host's copy steers the
// vehicle or refuses with a reason, and publishes the orders, from which every computer draws the destinations.
//
// A Twin turns this on with an owner scope that applies LunCoNavigationAPI, carries its settings and has a program
// child that references this file and sets its surface (a prim owns one program, so navigation has an owner of its own):
//   def Scope "Navigation" (prepend apiSchemas = ["LunCoNavigationAPI"]) {
//       double3 lunco:navigation:boundsMin = (...)      the box the point the view turns around stays in
//       double3 lunco:navigation:boundsMax = (...)
//       double lunco:navigation:startDistance = ...      metres from that point when the plan view starts
//       double lunco:navigation:minDistance = ...
//       double lunco:navigation:maxDistance = ...
//       double lunco:navigation:sendThrottle = ...       cruise throttle limit of a sent vehicle, 0 to 1
//       double lunco:navigation:arriveRadius = ...       metres from the point that count as arrived
//       rel lunco:navigation:focus = </...>              optional: the plan view starts over the ground below this prim;
//                                                        without it, around the point the starting camera looks at
//       def Scope "Program" (prepend apiSchemas = ["LunCoProgramAPI", "LunCoUiSchemaAPI"]) {
//           uniform token info:implementationSource = "sourceAsset"
//           uniform asset info:sourceAsset = @lunco://scenarios/twin_navigation.rhai@
//           string lunco:ui:surfaceId = "twin-navigation"
//           string lunco:ui:visibilityMode = "always"
//       }
//   }
// Every setting but the focus is required: a Twin states its own scale.

fn settings() {[
    ["boundsMin","lunco:navigation:boundsMin"],["boundsMax","lunco:navigation:boundsMax"],
    ["start","lunco:navigation:startDistance"],["min","lunco:navigation:minDistance"],["max","lunco:navigation:maxDistance"],
    ["throttle","lunco:navigation:sendThrottle"],["radius","lunco:navigation:arriveRadius"]
]}
fn tools() {[["move","Move","M"],["rotate","Rotate","R"],["send","Send","T"]]}
fn tool_hint(tool) {
    #{move:"Drag to move. Wheel zooms. Click a vehicle to select it, double click it to drive.",
      rotate:"Drag to turn and tilt the view. Wheel zooms.",
      send:"Click the ground to send the selected vehicle there. Drag moves the view."}[tool]
}
fn order_colour() {[0.98,0.55,0.08]}

fn on_start(me,ctx) {
    for e in ["scene.drag","scene.activate","runtime.ui.action","cmd:AcquireControl","cmd:ReleaseControlSource",
              "cmd:ReleaseControlClaim","host.request","session.value"] {subscribe(e);}
    this.me=me;
    let path=usd_path(me);
    let names=settings().map(|s| s[1]);
    let r=query("QueryUsdPrim",#{path:path,attrs:names,rels:["lunco:navigation:focus"],source_entity_id:me,position:false});
    if r==() || r.attrs==() || r.relationships==() {throw "Twin navigation cannot read its settings on "+path;}
    let cfg=#{};
    for s in settings() {
        let v=r.attrs[s[1]];
        if v==() {throw "Twin navigation needs "+s[1]+" on "+path;}
        cfg[s[0]]=v;
    }
    let focus=r.relationships["lunco:navigation:focus"];
    if focus.len()>1 {throw "lunco:navigation:focus on "+path+" names more than one prim";}
    this.focus=if focus.len()==1 {focus[0]} else {()};
    this.cfg=cfg;
    this.tool="move"; this.drag=(); this.unit=(); this.orders=#{}; this.sent=[]; this.marked=false; this.asked=();
    this.driving=(); this.message=""; this.plan=false;
    // Without a window there is no view to move: orders still work (navigation.send).
    if !is_unattended() {this.enter_plan(this.start_pivot());}
    this.show();
    this.orders_changed();
}

// The ground below the focus prim, or () when the Twin names no focus. The terrain height field comes first: a ray
// from above would strike the focus itself.
fn start_pivot() {
    if this.focus==() {return ();}
    let r=query("QueryUsdPrim",#{path:this.focus,attrs:[],source_entity_id:this.me});
    if r==() || r.world_position==() {throw "Twin navigation cannot place its focus "+this.focus;}
    let p=r.world_position;
    let ground=on_ground(p[0],p[2]) ?? this.ground_below(p[0],p[2]);
    if ground==() {throw "There is no ground below the navigation focus "+this.focus;}
    ground
}

// ── Camera levels ──────────────────────────────────────────────────────────────────────────────────────────────────
fn limits() {
    let c=this.cfg;
    let r=cmd("SetPivotCameraLimits",#{min_distance_m:c.min,max_distance_m:c.max,min_pitch_deg:-89.0,max_pitch_deg:-5.0,
        bounds_min:c.boundsMin,bounds_max:c.boundsMax,response_hz:12.0,zoom_step:0.12,zoom_to_cursor:true});
    if cmd_refused(r) {throw "The plan view limits were rejected: "+r.to_string();}
}
// pivot: the point to turn around, or () for the point the camera now looks at.
fn enter_plan(pivot) {
    // Keep the heading, look down on the ground as a plan does.
    let view=#{distance_m:this.cfg.start,pitch_deg:-35.0};
    if pivot!=() {view.pivot=pivot;}
    let r=cmd("SetPivotCamera",view);
    if cmd_refused(r) {throw "The plan view could not start: "+r.to_string();}
    this.limits();
    this.plan=true;
}
fn leave_plan() {
    let r=cmd("ReleasePivotCamera",#{});
    if cmd_refused(r) {throw "The view could not leave the plan: "+r.to_string();}
    this.plan=false;
}
// The level is kept here, from the commands this program sent: the window reports the camera a frame or more later.
fn plan_active() {this.plan}
fn toggle_view() {
    if is_unattended() {this.say("There is no window to look through."); return;}
    if this.driving!=() {this.say("Leave the vehicle first ("+input_hint("cancel")+")."); return;}
    if this.plan_active() {
        this.leave_plan();
    } else {
        this.enter_plan(());
    }
    this.show();
}

// ── The ground under the pointer ───────────────────────────────────────────────────────────────────────────────────
// What the pointer's ray strikes first, or () if it strikes nothing within reach.
fn ground_at(screen) {
    let ray=viewport_ray(screen);
    if ray==() {return ();}
    let hit=raycast(ray.origin,ray.direction,this.cfg.max*4.0);
    if hit==() || hit.hit!=true {return ();}
    hit.point
}
// The ground under (x, z): the first surface a ray down from above the navigation box enters, else the terrain
// height field. The ray is not solid: a collider that contains its start is passed through, not struck at once.
fn ground_below(x,z) {
    let hit=query("Raycast",#{origin:[x,this.cfg.boundsMax[1]+50.0,z],dir:[0.0,-1.0,0.0],
        max:this.cfg.boundsMax[1]-this.cfg.boundsMin[1]+100.0,solid:false});
    if hit!=() && hit.hit==true {return hit.point;}
    on_ground(x,z)
}
// Where the pointer's ray meets the level y, or () if it looks above it.
fn on_level(screen,y) {
    let r=viewport_ray(screen);
    if r==() {return ();}
    let o=r.origin; let d=r.direction;
    if d[1]>-0.0001 {return ();}
    let t=(y-o[1])/d[1];
    if t<=0.0 {return ();}
    [o[0]+d[0]*t,y,o[2]+d[2]*t]
}

// ── Dragging ───────────────────────────────────────────────────────────────────────────────────────────────────────
fn handle_drag(c) {
    if c.phase=="start" {this.drag=#{last:c.start};}
    if this.drag==() {return;}
    if c.phase=="end" || c.phase=="cancel" {this.drag=(); return;}
    let now=pivot_camera();
    if now==() {this.drag=(); return;}
    let goal=now.goal;
    if this.tool=="rotate" {
        let dx=c.position[0]-this.drag.last[0]; let dy=c.position[1]-this.drag.last[1];
        cmd("SetPivotCamera",#{yaw_deg:goal.yaw_deg-dx*0.3,pitch_deg:goal.pitch_deg-dy*0.25,duration_s:0.0});
    } else {
        // The ground point under the last pointer goes under the new one; both rays are from the same camera.
        let a=on_level(this.drag.last,goal.pivot[1]); let b=on_level(c.position,goal.pivot[1]);
        if a!=() && b!=() {
            cmd("SetPivotCamera",#{pivot:[goal.pivot[0]+a[0]-b[0],goal.pivot[1],goal.pivot[2]+a[2]-b[2]],duration_s:0.0});
        }
    }
    this.drag.last=c.position;
}

// ── Clicks ─────────────────────────────────────────────────────────────────────────────────────────────────────────
// scene_interaction.rhai possesses a vehicle on a click only outside the plan view; here a click selects it.
fn handle_click(c) {
    if c.button!="primary" || c.scene_interaction_mode!="simulation" || !this.plan_active() {return;}
    // The control endpoint of a vehicle under the pointer is an entity id; anything else is no vehicle.
    let vehicle=c.possession_target_id;
    if type_of(vehicle)!="i64" {vehicle=();}
    let double=c.click_count==2;
    if vehicle!=() {
        if double {this.drive(vehicle);} else {this.select(vehicle);}
        return;
    }
    if this.tool=="send" && !double {
        if this.unit==() {this.say("Select a vehicle first: click it."); return;}
        let at=this.ground_at(c.screen_position);
        if at==() {this.say("Point at the ground to send "+this.name_of(this.unit)+"."); return;}
        this.send(this.unit,at);
        return;
    }
    if double {
        let at=this.ground_at(c.screen_position);
        if at!=() {
            let now=pivot_camera();
            let far=if now==() {this.cfg.start} else {now.goal.distance};
            cmd("SetPivotCamera",#{pivot:at,distance_m:min(far,max(this.cfg.min*3.0,20.0)),duration_s:0.8});
        }
    }
}
fn name_of(id) {
    let p=usd_path(id);
    if p==() {return "the vehicle";}
    let parts=p.split("/");
    parts[parts.len()-1]
}
fn select(vehicle) {
    this.unit=vehicle;
    let r=cmd("SelectEntities",#{entity_ids:[vehicle]});
    if cmd_refused(r) {this.say("The vehicle could not be selected: "+r.to_string()); return;}
    this.say(this.name_of(vehicle)+" selected. Send (T) and click the ground, or double click it to drive.");
}

// ── Driving ────────────────────────────────────────────────────────────────────────────────────────────────────────
fn drive(vehicle) {
    if this.sent_to(vehicle)!=() {this.ask("navigation.stop",#{vehicle:vehicle});}
    // The vehicle's camera takes the plan view's place; a refusal leaves the view as it is.
    let r=cmd("AcquireControl",#{target:vehicle,bind_camera:true});
    if r.ok!=true {
        this.say(this.name_of(vehicle)+" cannot be driven: "+r.to_string());
        return;
    }
    this.driving=#{vehicle:vehicle,plan:this.plan_active()};
    this.plan=false;
    this.say("Driving "+this.name_of(vehicle)+". "+input_hint("cancel")+" leaves it.");
}
// The vehicle on wheels nearest to the middle of the view that nobody drives, or ().
fn nearest_free_rover() {
    let held=query("NetworkStatus").control.map(|c| c.gid);
    let free=[];
    for e in list_entities() {
        if e.control_bound && e.pos!=() && !held.contains(e.id) && this.order_kind(e.id)!=() {free.push(e);}
    }
    if free.is_empty() {return ();}
    let view=pivot_camera();
    if view==() {return free[0].id;}
    min_by(free,|e| vlen(vsub(e.pos,view.goal.pivot))).id
}
// Possession ended (the cancel key, the vehicle's own panel or another program): the view goes back to where it was.
fn released() {
    if this.driving==() {return;}
    // The camera returns to the view it had.
    this.plan=this.driving.plan; this.driving=();
    this.say("");
}

// ── Orders ─────────────────────────────────────────────────────────────────────────────────────────────────────────
// How a vehicle takes an order, from its own ports.
fn order_kind(vehicle) {
    let r=query("ReadPortsBatch",#{targets:[#{api_id:vehicle,port_names:["autopilot_enable","autopilot_target_x","autopilot_target_z"]}]});
    if r!=() && r.ok!=false && r.entities!=() && !r.entities.is_empty() {return "autopilot";}
    if nav_command(vehicle,[0.0,0.0,0.0],this.cfg.throttle,this.cfg.radius)!=() {return "steer";}
    ()
}
// An order goes to the host, which on a computer of its own is this program.
fn ask(action,value) {
    let r=ask_host(action,value);
    if cmd_refused(r) {this.say("The host could not be asked: "+r.to_string());}
}
fn send(vehicle,at) {
    this.asked=vehicle;
    this.ask("navigation.send",#{vehicle:vehicle,target:at});
}
fn stop_selected() {
    if this.unit==() {this.say("Select a vehicle first: click it."); return;}
    if this.sent_to(this.unit)==() {this.say(this.name_of(this.unit)+" has no order."); return;}
    this.ask("navigation.stop",#{vehicle:this.unit});
    this.say(this.name_of(this.unit)+" stopped.");
}

// Every computer: the orders the host published, as a list of #{vehicle,target}.
fn sent_to(vehicle) {
    for o in this.sent {if o.vehicle==vehicle {return o;}}
    ()
}
fn orders_changed() {
    let before=this.sent;
    this.sent=session_value("navigation.orders") ?? [];
    for o in before {
        if this.sent_to(o.vehicle)==() && arrived(o.vehicle,o.target,this.cfg.radius) {
            notify_kind(this.name_of(o.vehicle)+" arrived","success");
        }
    }
    this.mark();
    if this.asked!=() && this.sent_to(this.asked)!=() {
        this.say(this.name_of(this.asked)+" is on its way.");
        this.asked=();
    } else {
        this.show();
    }
}
// One post at each vehicle's destination.
fn mark() {
    let objects=[];
    for o in this.sent {
        let t=o.target;
        objects.push(#{key:o.vehicle.to_string(),translation:[t[0],t[1]+1.0,t[2]],size:[0.25,2.0,0.25],color:order_colour(),
            mass:(),collider:false,active:true,visible:true});
    }
    if objects.is_empty() && !this.marked {return;}
    let r=cmd("ReplaceRuntimeObjects",#{group:"navigation-orders",objects:objects});
    if r.ok!=true {throw "The destinations could not be shown: "+r.to_string();}
    this.marked=!objects.is_empty();
}

// The host: decide on a request and steer what was sent.
fn handle_request(request) {
    let peer=request.peer; let v=request.value;
    if request.action=="navigation.stop" {this.cancel(v.vehicle); return;}
    if request.action!="navigation.send" {return;}
    let refusal=this.start_order(v.vehicle,v.target);
    if refusal=="" {return;}
    if peer==() {this.asked=(); this.say(refusal); return;}
    let r=refuse_request(peer,request.action,refusal);
    if cmd_refused(r) {throw "A request could not be answered: "+r.to_string();}
}
// Why the order is not taken, or "" once the vehicle has it.
fn start_order(vehicle,at) {
    for c in query("NetworkStatus").control {
        if c.gid==vehicle {return this.name_of(vehicle)+" is being driven.";}
    }
    let kind=this.order_kind(vehicle);
    if kind==() {return this.name_of(vehicle)+" takes no orders: it has no autopilot or steering ports.";}
    if kind=="autopilot" {
        // The guidance brakes to a halt on the edge of the circle it is given, so it is given half the accepted one:
        // the vehicle comes to rest inside the circle the order is judged by (as crater_relay.rhai does).
        let r=modelica_waypoint(vehicle,at,this.cfg.throttle,this.cfg.radius*0.5,0.0);
        if cmd_refused(r) {return this.name_of(vehicle)+" refused the order: "+r.to_string();}
    }
    this.orders[vehicle.to_string()]=#{vehicle:vehicle,target:at,kind:kind};
    this.publish();
    ""
}
fn cancel(vehicle) {
    let key=vehicle.to_string();
    let order=this.orders[key];
    if order==() {return;}
    if order.kind=="autopilot" {modelica_waypoint_stop(vehicle);} else {brake(vehicle);}
    this.orders.remove(key);
    this.publish();
}
fn publish() {
    let list=this.orders.values().map(|o| #{vehicle:o.vehicle,target:o.target});
    let r=publish_session_value("navigation.orders",list);
    if cmd_refused(r) {throw "The orders could not be published: "+r.to_string();}
}
fn follow_orders() {
    let done=[];
    for key in this.orders.keys() {
        let o=this.orders[key];
        if o.kind=="steer" {
            if nav_to(o.vehicle,o.target,this.cfg.throttle,this.cfg.radius) {done.push(key);}
        } else if arrived(o.vehicle,o.target,this.cfg.radius) {
            modelica_waypoint_stop(o.vehicle);
            done.push(key);
        }
    }
    for key in done {this.orders.remove(key);}
    if !done.is_empty() {this.publish();}
}

// ── The panel ──────────────────────────────────────────────────────────────────────────────────────────────────────
fn say(text) {this.message=text; this.show();}
fn show() {
    let plan=this.plan_active();
    let items=[];
    for t in tools() {
        items.push(#{id:t[0],label:t[1]+" ("+t[2]+")",fill:if plan && this.tool==t[0] {"var(--button-border)"} else {"var(--button-background)"}});
    }
    cmd("SetRuntimeUiDataSource",#{namespace:"twin-navigation",source:"tools",items:items});
    let unit=if this.unit==() {"No vehicle selected"} else {this.name_of(this.unit)+(if this.sent_to(this.unit)!=() {" · on its way"} else {""})};
    cmd("SetRuntimeUiFormValues",#{form_id:"twin_navigation",values:#{
        view:if this.driving!=() {"Driving"} else if plan {"3D view (C)"} else {"Plan view (C)"},
        hint:if this.message!="" {this.message} else if plan {tool_hint(this.tool)} else {"Free flight: W A S D move, right drag looks. C returns to the plan view."},
        unit:unit}});
    this.show_first_steps(plan);
}

// The simple interface: one button and one line.
fn show_first_steps(plan) {
    let step=if this.driving==() {#{action:"navigation.drive",label:"Drive a rover"}} else {#{action:"navigation.leave",label:"Leave the rover"}};
    cmd("SetRuntimeUiDataSource",#{namespace:"visitor",source:"actions",items:[step]});
    let hint=if this.driving!=() {
        input_hint("forward")+" "+input_hint("left")+" "+input_hint("backward")+" "+input_hint("right")+" to drive. Drag to look around."
    } else if this.message!="" {this.message}
      else if plan {"Drag to move, wheel to zoom, click a rover to select it."}
      else {"W A S D to fly, right drag to look around."};
    cmd("SetRuntimeUiDataSource",#{namespace:"visitor",source:"hints",items:[#{id:"hint",text:hint}]});
}

fn on_event(me,evt,ctx) {
    if evt.name=="scene.drag" {
        // Only a plain primary drag in the simulation view is published as scene.drag (scene_interaction.rhai).
        if this.plan_active() {this.handle_drag(evt.value);}
        return;
    }
    if evt.name=="scene.activate" {this.handle_click(evt.value); return;}
    if evt.name=="cmd:AcquireControl" {return;}
    if evt.name=="cmd:ReleaseControlSource" || evt.name=="cmd:ReleaseControlClaim" {
        // One that names a peer is another user's.
        if evt.value.peer==() {this.released();}
        return;
    }
    if evt.name=="host.request" {this.handle_request(evt.value); return;}
    if evt.name=="session.value" {if evt.value.key=="navigation.orders" {this.orders_changed();} return;}
    if evt.name!="runtime.ui.action" {return;}
    let a=evt.value.action;
    let p=evt.value.parameters ?? #{};
    if a=="navigation.tool" {
        if !this.plan_active() && this.driving==() {this.enter_plan(());}
        this.tool=p.tool; this.message=""; this.show(); return;
    }
    if a=="navigation.view" {this.toggle_view(); return;}
    if a=="navigation.drive" {
        let vehicle=this.unit ?? this.nearest_free_rover();
        if vehicle==() {this.say("Every rover here is being driven."); return;}
        this.drive(vehicle); return;
    }
    if a=="navigation.leave" {
        if this.driving==() {return;}
        let r=cmd("ReleaseControlSource",#{});
        if cmd_refused(r) {this.say(this.name_of(this.driving.vehicle)+" could not be left: "+r.to_string());}
        return;
    }
    if a=="navigation.stop" {this.stop_selected(); return;}
    // An order without a pointer, from a panel, a map or another program: #{x, z} and optionally the vehicle's entity
    // id (else the selected one).
    if a=="navigation.send" {
        let vehicle=p.vehicle ?? this.unit;
        if type_of(vehicle)!="i64" {this.say("Select a vehicle first: click it."); return;}
        if p.x==() || p.z==() {throw "navigation.send needs x and z";}
        let at=this.ground_below(p.x.to_float(),p.z.to_float());
        if at==() {this.say("There is no ground at "+p.x+", "+p.z+"."); return;}
        this.unit=vehicle;
        this.send(vehicle,at);
        return;
    }
}

fn tick_orders(me) {this.follow_orders(); true}
fn never(me) {false}
fn task(me,ctx) {step(Fn("tick_orders"),Fn("never"))}
