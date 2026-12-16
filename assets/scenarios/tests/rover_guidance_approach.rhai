// Native Modelica waypoint guidance: stopping starts inside the arrival circle.
const ROOT = "/RocketEngineObservables";
fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [],
      query_reads: ["ListOpenDocuments", "CosimStatus"], required_inputs: []}
}
fn on_start(me, ctx) {
    this.done=false; this.ticks=0; this.failures=[]; this.names=[];
    let doc=();
    for item in query("ListOpenDocuments").open_documents {
        if item.kind=="usd" && item.title=="modelica_variable_projection" {doc=item.doc_id;}
    }
    if doc==() {throw("guidance fixture document is missing");}
    for mode in [0.0,1.0] {
        for outside in [false,true] {
            let name="Guidance"+mode.to_int()+outside.to_string();
            this.names.push(#{name:ROOT+"/"+name, outside:outside, mode:mode});
            let attached=assembly_edit::attach_program(doc,#{edit_target:"@runtime@",host_path:ROOT,
                name:name,source_asset:"lunco://models/LunCo/Mobility/RoverAutopilotGuidance.mo",
                inputs:[#{name:"enabled",type_name:"double",default_value:1.0,connection:()},
                    #{name:"speed",type_name:"double",default_value:0.2,connection:()},
                    #{name:"radius",type_name:"double",default_value:1.2,connection:()},
                    #{name:"target_z",type_name:"double",default_value:if outside {-1.43} else {-1.0},connection:()},
                    #{name:"turn_in_place",type_name:"double",default_value:mode,connection:()}],
                outputs:[#{name:"throttle_cmd",type_name:"double",connections:[]},
                    #{name:"brake_cmd",type_name:"double",connections:[]}],realtime_safe:false});
            if attached==() || attached.ok!=true {throw("guidance fixture rejected: "+attached);}
        }
    }
}
fn on_tick(me,ctx) {
    if this.done {return;}
    this.ticks+=1;
    if this.ticks>300 {throw("guidance fixture admission timed out");}
    let status=query("CosimStatus");
    let ready=true;
    let rows=[];
    for spec in this.names {
        let found=();
        for row in status.entities {if row.name==spec.name {found=row;}}
        if found==() || found.status!="Running" {ready=false;}
        rows.push(found);
    }
    if !ready {return;}
    this.done=true;
    for i in 0..this.names.len() {
        let spec=this.names[i];let out=rows[i].outputs;
        if spec.outside {
            this.failures.push(t_true(out.brake_cmd.abs()<1e-9,spec.name+" brakes outside the arrival circle: "+out.brake_cmd));
            this.failures.push(t_true(out.throttle_cmd>=0.07-1e-9,spec.name+" loses crawl torque before arrival: "+out.throttle_cmd));
        } else {
            this.failures.push(t_true(out.throttle_cmd.abs()<1e-9,spec.name+" drives inside the stop band"));
            this.failures.push(t_true((out.brake_cmd-1.0).abs()<1e-9,spec.name+" fails to brake inside the stop band"));
        }
    }
    report_verdict(this.failures,"ROVER GUIDANCE APPROACH","ROVER_GUIDANCE_APPROACH");
}
