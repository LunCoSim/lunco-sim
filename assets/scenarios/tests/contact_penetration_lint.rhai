// The live contact lint reports through the event feed that Recent Events reads.
const TEST_KIND="headless";
fn simulation_dependencies(me,ctx) {
    #{modelica_entities:[],entity_reads:[],entity_writes:[],query_reads:[],required_inputs:[]}
}
fn on_start(me,ctx) {
    this.start=sim_tick();this.done=false;this.messages=[];this.warnings=true;
    subscribe("physics.contact-penetration");
}
fn on_event(me,evt,ctx) {
    if evt.name!="physics.contact-penetration" {return;}
    // A contact that later clears reports its peak once more; count the onsets.
    if !evt.value.contains(" penetrate by ") {return;}
    this.messages.push(evt.value);
    this.warnings=this.warnings && evt.severity=="Warning";
}
fn reports(messages,name) {
    let count=0;
    for message in messages {if message.contains("/World/"+name+" ") {count+=1;}}
    count
}
fn on_tick(me,ctx) {
    if this.done || sim_tick()-this.start<120 {return;}
    this.done=true;
    let m=this.messages;
    print("CONTACT PENETRATION LINT "+m);
    report_verdict([
        t_true(reports(m,"Default")==1,"a body without an authored limit is judged by the default once"),
        t_true(reports(m,"Strict")==1,"an authored object limit is enforced once"),
        t_true(reports(m,"Relaxed")==0,"a relaxed object limit admits the same contact"),
        t_true(reports(m,"Group/Inherited")==0,"a parent limit covers its children"),
        t_true(reports(m,"Group/Override")==1,"an object limit overrides its parent"),
        t_true(reports(m,"Kinematic")==0,"a kinematic body in a static one is not judged"),
        t_true(m.len()==3 && this.warnings,"only the three violations are reported, as warnings"),
        t_true(m.len()==3 && m.filter(|x| x.contains("default limit is 5")).len()==1
            && m.filter(|x| x.contains("authored limit is 2")).len()==2,
            "each report names the limit it was judged by")
    ],"Contact penetration lint","CONTACT_PENETRATION_LINT");
}
