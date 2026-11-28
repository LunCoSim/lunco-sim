// Run against a session that has opened scenes/tests/powered_equipment_assembly.usda
// as a USD document. Its /PoweredEquipmentTest/Equipment network reads every member
// input from another member, and Transmitter.inputs:tx_active reads LinkAperture.
import "lunco://scripting/tools/network_boundary" as network_boundary;

let doc = ();
for document in query("ListOpenDocuments", #{}).open_documents {
    if document.kind == "usd" && document.origin != () && document.origin.path != ()
        && document.origin.path.ends_with("powered_equipment_assembly.usda") {
        doc = document.doc_id;
    }
}
let root = "/PoweredEquipmentTest/Equipment";
let aperture = root + "/Radio/YawHead/DishGimbal/DishHead/LinkAperture";
let checks = [t_true(doc != (), "powered equipment fixture is open as a USD document")];
if doc != () {
    let authored = network_boundary::members(doc, root);
    checks.push(t_true(authored.ok && authored.members.len() == 4,
        "explicit network membership is read from the composed collection"));
    let routed = network_boundary::route_external_inputs_plan(doc, "@root@", root,
        authored.members, |prim, property| "unused");
    checks.push(t_true(routed.ok && routed.no_op,
        "a network whose members read only each other needs no boundary routes"));

    let planned = authored.members.filter(|member| member != aperture);
    let split = network_boundary::route_external_inputs_plan(doc, "@root@", root, planned,
        |prim, property| "aperture_" + property.sub_string("outputs:".len()));
    let boundary = (); let retarget = ();
    if split.ok {
        for op in split.ops {
            let edge = op.SetConnection;
            if edge.path == root { boundary = edge; } else { retarget = edge; }
        }
    }
    checks.push(t_true(split.ok && split.boundary_count == 1 && split.ops.len() == 2,
        "a member read from outside the planned membership gets one boundary route"));
    checks.push(t_true(boundary != () && boundary.name == "inputs:aperture_tx_active"
        && boundary.sources == [aperture + ".outputs:tx_active"],
        "the root boundary input names the real producer"));
    checks.push(t_true(retarget != () && retarget.path == root + "/Transmitter"
        && retarget.name == "inputs:tx_active"
        && retarget.sources == [root + ".inputs:aperture_tx_active"],
        "the member input is retargeted to the root boundary"));

    let rejected = network_boundary::route_external_inputs_plan(doc, "@root@", root, planned,
        |prim, property| "bad.name");
    checks.push(t_true(!rejected.ok && rejected.ops.len() == 0,
        "a boundary name that is not a plain port identifier rejects the whole plan"));
    let empty = network_boundary::route_external_inputs_plan(doc, "@root@", root, [],
        |prim, property| "unused");
    checks.push(t_true(!empty.ok, "boundary planning without members is rejected"));
}
report_verdict(checks, "NETWORK BOUNDARY PLANNING", "NETWORK_BOUNDARY_PLANNING");
