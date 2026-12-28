// @timing presentation
// Replay an equipment pick and a subject-to-subject possession before returning.
const TEST_SCENE = "scenes/luncosim/crater_cup.usda";
const AVATAR="/World/Avatar";
const SCOUT="/World/Scout";
const PRESS="/World/Works/PackingLine";
const COMET="/World/Comet";
const TANK="/World/ProductTank1/Insulation";

fn simulation_dependencies(me,ctx) {
    #{entity_reads:[find_path(AVATAR),find_path(SCOUT),find_path(COMET),find_path(PRESS),find_path(TANK)],
      entity_writes:[find_path(AVATAR),find_path(SCOUT),find_path(COMET),find_path(PRESS)],
      modelica_entities:[],query_reads:["GetReadiness"],required_inputs:[]}
}
// The guided HUD belongs to the window, which answers on a later update: ()
// while the answer is pending.
fn guided_cards() {
    let answer = this.window_command("guided_hud", "InspectGuidedHud", #{});
    if answer == () { return (); }
    if !answer.ok { throw answer.error; }
    answer.data.cards
}

// Checks the guidance once it names every word, or after two seconds without
// them. Returns false until then.
fn check_hint(words, message) {
    let cards = this.guided_cards();
    if cards == () { return false; }
    let text = if cards.len() > 0 { cards[0].hint } else { "" };
    let holds = words.all(|word| text.contains(word));
    if !("hint_since" in this) { this.hint_since = clock_snapshot().world_sim_s; }
    if !holds && clock_snapshot().world_sim_s - this.hint_since < 2.0 { return false; }
    this.remove("hint_since");
    this.checks.push(t_true(holds, message + ": " + text));
    true
}

fn check_command(result) {if !result.ok {throw result.error;}}
fn distance(a,b) {
    let dx=a[0]-b[0];let dy=a[1]-b[1];let dz=a[2]-b[2];
    (dx*dx+dy*dy+dz*dz).sqrt()
}
fn capture_avatar() {
    this.avatar=find_path(AVATAR);
    this.position=world_pos(this.avatar);
    this.direction=world_forward(this.avatar);
    this.up=world_up(this.avatar);
    this.plan=pivot_camera().goal;
    this.checks=[];
}
// The window's own camera, which the simulation knows by what it shows.
fn shown_eye() {viewport_ray([640.0,360.0]).origin}
fn plan_view_restored() {
    let shown=pivot_camera();
    shown!=() && distance(shown.goal.pivot,this.plan.pivot)<0.01 && (shown.goal.distance-this.plan.distance).abs()<0.01
        && (shown.goal.yaw_deg-this.plan.yaw_deg).abs()<0.1 && (shown.goal.pitch_deg-this.plan.pitch_deg).abs()<0.1
}
fn avatar_pose_restored() {
    this.plan_view_restored() && current_camera_name()==AVATAR && distance(world_pos(this.avatar),this.position)<0.01 &&
        distance(world_forward(this.avatar),this.direction)<0.001 && distance(world_up(this.avatar),this.up)<0.001
}
fn aim_at(path) {
    this.pt=viewport_position(find_path(path));
    if this.pt==() {throw "Camera test cannot project "+path;}
    input_pointer_move(this.pt[0],this.pt[1]);
}
fn press(me) {input_pointer_press("primary",this.pt[0],this.pt[1]);}
fn release(me) {input_pointer_release("primary",this.pt[0],this.pt[1]);}
fn task(me,ctx) {
    seq([wait_until(|m| query("GetReadiness").ready && current_camera_name()==AVATAR
             && find_path(TANK)>=0 && viewport_position(find_path(TANK))!=()),
         wait_until(|m| {let cards=this.guided_cards();cards!=() && cards.len()>0}),
         once(|m| {this.capture_avatar();this.aim_at(TANK);}),wait(0.25),once(Fn("press")),wait(0.15),once(Fn("release")),wait(0.6),
         wait_until(|m| this.check_hint(["Oxygen receiver","kg","kPa","K"],
             "picking the receiver shows live gas telemetry")),
         wait_until(|m| viewport_position(find_path(SCOUT+"/RoofPanel"))!=()),
         once(|m| {this.aim_at(SCOUT+"/RoofPanel");}),wait(0.25),
         repeat(2,seq([once(Fn("press")),wait(0.05),once(Fn("release")),wait(0.05)])),
         wait_until(|m| current_camera_name().ends_with("/MastCam")),
         once(|m| {
             let driven = is_controlled(find_path(SCOUT));
             let camera = current_camera_name();
             this.checks.push(t_true(driven && camera.ends_with("/MastCam"),
                 "a double click on Scout takes it and activates the mounted camera (controlled=" + driven + ", camera=" + camera + ")"));
             check_command(cmd("AcquireControl",#{target:find_path(PRESS),bind_camera:true}));
         }),wait(0.6),once(|m| {
             this.checks.push(t_true(is_controlled(find_path(PRESS)),"switching directly to the press changes possession"));
             check_command(cmd("ReleaseControlSource",#{source:this.avatar}));
         }),wait(0.6),once(|m| {
             this.checks.push(t_true(this.avatar_pose_restored(),"release restores the original avatar pose and plan view "+this.position+" -> "+world_pos(this.avatar)));
             check_command(cmd("AcquireControl",#{target:find_path(COMET),bind_camera:true}));
         }),wait(1.0),once(|m| {
             this.follow_eye=shown_eye();
             check_command(cmd("FocusTarget",#{target:find_path(COMET)}));
         }),wait(0.6),once(|m| {
             this.checks.push(t_true(is_controlled(find_path(COMET)) && distance(shown_eye(),this.follow_eye)>1.0,
                 "the window enters orbit view while controlling Comet"));
             check_command(cmd("ReturnFromOrbit",#{camera:this.avatar}));
         }),wait(0.2),once(|m| {
             this.checks.push(t_true(distance(shown_eye(),this.follow_eye)>0.5,
                 "release is issued during the animated orbit return"));
             check_command(cmd("ReleaseControlSource",#{source:this.avatar}));
         }),wait(1.5),once(|m| {
             this.checks.push(t_true(!is_controlled(find_path(COMET)) && this.avatar_pose_restored(),
                 "releasing during orbit return restores the plan view and frees Comet"));
             report_verdict(this.checks,"CRATER CAMERA","CRATER_CAMERA");
         })])
}
