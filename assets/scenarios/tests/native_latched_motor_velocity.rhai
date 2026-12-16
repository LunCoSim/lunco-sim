const NAMES=["BaseMotor","MiddleMotor","ToeMotor","ControlMotor"];
fn simulation_dependencies(me,ctx) {
 let ids=[];for name in NAMES {ids.push(find_path("/World/"+name));}
 #{modelica_entities:[],entity_reads:ids,entity_writes:[],query_reads:["ReadPortsBatch"],required_inputs:[]}
}
fn on_start(me,ctx) {
 this.start=sim_tick();this.first=();this.previous=();this.sums=[0.0,0.0,0.0,0.0];this.done=false;
 this.rate_tolerance=param(me,"rate_tolerance");this.settle_seconds=param(me,"settle_seconds");this.sample_seconds=param(me,"sample_seconds");
}
fn sample() {
 let targets=[];for name in NAMES {targets.push(#{api_id:find_path("/World/"+name),port_names:["angle","angular_velocity"]});}
 let batch=read_ports_batch(targets);let rows=[];
 for entity in batch.entities {
  let angle=();let speed=();for port in entity.ports {
   if port.name=="angle" && port.direction=="out" {angle=port.value;}
   if port.name=="angular_velocity" && port.direction=="out" {speed=port.value;}
  }
  if angle==() || speed==() {throw("native angle/rate sample is unavailable");}
  rows.push(#{angle:angle,speed:speed});
 }
 #{tick:batch.sim_tick,rows:rows}
}
fn on_tick(me,ctx) {
 if this.done {return;}
 let h=clock_snapshot().simulation_dt_s;
 if (sim_tick()-this.start).to_float()*h<this.settle_seconds {return;}
 let current=sample();
 if this.first==() {this.first=current;this.previous=current;return;}
 let elapsed=(current.tick-this.previous.tick).to_float()*h;
 for i in 0..NAMES.len() {this.sums[i]+=0.5*(this.previous.rows[i].speed+current.rows[i].speed)*elapsed;}
 this.previous=current;
 let duration=(current.tick-this.first.tick).to_float()*h;
 if duration<this.sample_seconds {return;}
 this.done=true;let failures=[];
 for i in 0..NAMES.len() {
  let observed=(current.rows[i].angle-this.first.rows[i].angle)/duration;
  let native=this.sums[i]/duration;let agrees=(observed-native).abs()<=this.rate_tolerance;
  emit("NATIVE_LATCHED_MOTOR_VELOCITY_EVIDENCE_RESULT",#{result_index:i,result:#{id:NAMES[i],ok:agrees,coordinate_rate_rad_per_s:observed,native_rate_rad_per_s:native,tolerance_rad_per_s:this.rate_tolerance}});
  failures.push(t_true(agrees,NAMES[i]+" native rate disagrees with completed coordinate motion"));
 }
 report_verdict(failures,"Native latched motor velocity","NATIVE_LATCHED_MOTOR_VELOCITY");
}
