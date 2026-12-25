// Check the composed targets after both the part and its material are referenced.
fn bound(path, target) {
    let prim = query("QueryUsdPrim", #{path: path, rels: ["material:binding"]});
    if prim == () || prim.ok == false || !prim.active { return false; }
    if prim.relationships["material:binding"] != [target] { return false; }
    let material = query("QueryUsdPrim", #{path: target});
    material != () && material.type_name == "Material" && material.active
}

fn on_start(me, ctx) {
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.done = true;
    let lander = "/VehicleLibrary/Lander";
    let rover = "/VehicleLibrary/Rover";
    let checks = [];
    for axis in ["PX", "NX", "PZ", "NZ"] {
        let pad = lander + "/Leg" + axis + "/Pad" + axis;
        let contact = query("QueryUsdPrim", #{path: pad, rels: ["material:binding:physics"]});
        checks.push(t_true(contact != () && contact.relationships["material:binding:physics"]
            == [lander + "/PhysicsMaterials/LandingPadSlide"], pad + " lost its contact material"));
        checks.push(t_true(bound(pad + "/Crown/RibbedRing", pad + "/Crown/Looks/SatinAluminium"),
            pad + " crown binding"));
    }
    for side in ["L", "R"] {
        for row in ["F", "M", "R"] {
            let link = if row == "F" { "Rocker" } else { "Bogie" };
            let wheel = rover + "/" + link + side + "/Wheel_" + row + side;
            let render = wheel + "/Render";
            let proxy = query("QueryUsdPrim", #{path: wheel, attrs: [
                "height", "radius", "physxVehicleWheel:width", "physxVehicleWheel:radius"]});
            let drum = query("QueryUsdPrim", #{path: render + "/Drum", attrs: ["height", "radius"]});
            checks.push(t_true(proxy != () && proxy.ok != false && drum != () && drum.ok != false
                && proxy.attrs["height"] == drum.attrs["height"] && proxy.attrs["radius"] == drum.attrs["radius"]
                && near(proxy.attrs["physxVehicleWheel:width"], drum.attrs["height"], 0.000001)
                && near(proxy.attrs["physxVehicleWheel:radius"], drum.attrs["radius"], 0.000001)
                && bound(render + "/Drum", wheel + "/TireLook"),
                wheel + " tire dimensions must match the drum"));
            let hub = render + "/Hub";
            let mount = query("QueryUsdPrim", #{path: hub, attrs: ["xformOp:translate"]});
            let outboard = if side == "L" { -0.09 } else { 0.09 };
            checks.push(t_true(mount != () && mount.attrs["xformOp:translate"] == [outboard, 0.0, 0.0]
                && bound(hub + "/BeadAndFlange", hub + "/Looks/MachinedAlloy")
                && bound(render + "/Tread/Chevrons", render + "/Tread/Looks/GraphiteLaminate"),
                wheel + " outboard hub or tread"));
        }
    }
    let optics = rover + "/CameraHead/Optics";
    checks.push(t_true(bound(optics + "/Windows", optics + "/Looks/OpticalGlass"), "lens finish"));
    checks.push(t_true(!bound(optics + "/Bezels", optics + "/Looks/OpticalGlass")
        && bound(optics + "/Bezels", optics + "/Looks/MachinedAlloy"),
        "metal bezel must reject the adjacent glass binding"));
    for frame in [lander + "/SolarWingNX", lander + "/SolarWingPX", rover + "/SolarPanel/PanelFrame"] {
        checks.push(t_true(bound(frame + "/Trim/EdgeExtrusions", frame + "/Trim/Looks/SatinAluminium"),
            frame + " frame binding"));
    }
    checks.push(t_true(bound(lander + "/Hull", lander + "/Looks/MliFoil_Mat"), "lander blanket"));
    report_verdict(checks, "VEHICLE LIBRARY", "VEHICLE_LIBRARY");
}

fn on_stop(me, ctx) {
    if !this.done {
        report_verdict(["scene stopped before assembly checks"], "VEHICLE LIBRARY", "VEHICLE_LIBRARY");
    }
}
