// Production gate for the shipped acausal-network layout policy. The
// policy's diagram decisions are pure functions over composed network facts,
// so this scenario imports the policy module and checks its layout and route
// geometry directly. Whole-source synthesis runs only in its owner-supplied
// Twin lifecycle preparation context and is exercised by every generated rover.
import "lunco://scripting/policy/synth_acausal_network" as synth;

const TEST_KIND = "headless";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [],
       required_inputs: [] }
}

// Completes hand-written fixtures with the connector facts the host supplies:
// every component declares one electrical pin, and every edge joins those pins.
fn pin_facts(net) {
    let components = [];
    for component in net.components {
        component.declared_connectors = ["p"];
        component.connector_types = #{ p: "LunCo.Electrical.Pin" };
        components.push(component);
    }
    let connections = [];
    for edge in net.connections {
        edge.left_connector = "p";
        edge.right_connector = "p";
        connections.push(edge);
    }
    net.components = components;
    net.connections = connections;
    net
}

fn require(condition, message) {
    if !condition { throw message; }
}

fn require_no_overlap(layout, hub_path, message) {
    let occupied = [];
    for item in layout.members {
        if item.path == hub_path { continue; }
        let position = item.x.to_string() + ":" + item.y.to_string();
        if occupied.contains(position) { throw message; }
        occupied.push(position);
    }
}

fn require_connection(connections, left_path, right_path, message) {
    for edge in connections {
        if (edge.left_path == left_path && edge.right_path == right_path)
            || (edge.left_path == right_path && edge.right_path == left_path) {
            return;
        }
    }
    throw message;
}

fn test_repeated_power_components() {
    let components = [];
    components.push(#{ path: "/Rig/Battery_A", class: "LunCo.Electrical.Battery" });
    components.push(#{ path: "/Rig/Battery_B", class: "LunCo.Electrical.Battery" });
    components.push(#{ path: "/Rig/Solar_A", class: "LunCo.Electrical.SolarPanel" });
    components.push(#{ path: "/Rig/Solar_B", class: "LunCo.Electrical.SolarPanel" });
    let connections = [];
    connections.push(#{ left_path: "/Rig/Battery_A", right_path: "/Rig/Battery_B" });
    connections.push(#{ left_path: "/Rig/Battery_A", right_path: "/Rig/Solar_A" });
    connections.push(#{ left_path: "/Rig/Battery_A", right_path: "/Rig/Solar_B" });
    let net = #{
        components: components,
        connections: connections
    };
    let layout = synth::visual_layout(pin_facts(net), []);
    require(layout.members.len == 4, "repeated power members must all be placed");
    require(layout.members[0].path != layout.members[1].path,
        "repeated batteries must retain distinct identities");
    require(layout.members[2].path != layout.members[3].path,
        "repeated solar panels must retain distinct identities");
    require(layout.members[0].y != layout.members[1].y,
        "repeated batteries must not overlap");
    require(layout.members[2].y != layout.members[3].y,
        "repeated solar panels must not overlap");
    let occupied = [];
    for item in layout.members {
        let key = item.x.to_string() + ":" + item.y.to_string();
        require(!occupied.contains(key), "topology layout placed members on top of one another");
        occupied.push(key);
    }
    require_no_overlap(layout, "/Rig/Battery_A",
        "repeated power members must not overlap");
    let hub = synth::position(layout, "/Rig/Battery_A");
    require(hub.x == synth::HUB_X && hub.y == synth::BUS_Y,
        "highest-incidence topology member must own the bus hub position");
    true
}

fn test_topology_roles_put_sources_opposite_loads() {
    let components = [];
    components.push(#{
        path: "/Rig/Battery",
        class: "Vendor.Storage",
        topology_role: "storage"
    });
    components.push(#{
        path: "/Rig/Solar",
        class: "Vendor.Source",
        topology_role: "source"
    });
    components.push(#{
        path: "/Rig/Motor_A",
        class: "Vendor.Load",
        topology_role: "load"
    });
    components.push(#{
        path: "/Rig/Motor_B",
        class: "Vendor.Load",
        topology_role: "load"
    });
    let connections = [];
    connections.push(#{ left_path: "/Rig/Battery", right_path: "/Rig/Solar" });
    connections.push(#{ left_path: "/Rig/Battery", right_path: "/Rig/Motor_A" });
    connections.push(#{ left_path: "/Rig/Battery", right_path: "/Rig/Motor_B" });
    let net = #{
        components: components,
        connections: connections
    };
    let layout = synth::visual_layout(pin_facts(net), []);
    require_connection(connections, "/Rig/Battery", "/Rig/Solar",
        "the source must be connected to the storage hub");
    let battery = synth::position(layout, "/Rig/Battery");
    let solar = synth::position(layout, "/Rig/Solar");
    let motor_a = synth::position(layout, "/Rig/Motor_A");
    let motor_b = synth::position(layout, "/Rig/Motor_B");
    require(battery.x == synth::HUB_X && battery.y == synth::BUS_Y,
        "storage hub must remain at the topology center");
    require(solar.x < synth::power_rail_x(),
        "source components must occupy the source bank");
    require(motor_a.x >= synth::BRANCH_FIRST_X && motor_b.x >= synth::BRANCH_FIRST_X,
        "load components must occupy the opposite load bank");
    require(solar.x < synth::power_rail_x() && motor_a.x > synth::power_rail_x(),
        "source and load banks must be separated by the visual bus");
    require(solar.y != motor_a.y && solar.y != motor_b.y,
        "source and load banks must not share a horizontal lane");
    true
}

fn test_many_power_components() {
    let components = [];
    components.push(#{
        path: "/Rover/Battery",
        class: "LunCo.Electrical.Battery",
        topology_role: "storage"
    });
    components.push(#{
        path: "/Rover/SolarPanel",
        class: "LunCo.Electrical.SolarPanel",
        topology_role: "source"
    });
    let connections = [];
    for index in 0..8 {
        let path = "/Rover/Motor_" + index.to_string();
        components.push(#{
            path: path,
            class: "LunCo.Electrical.DCMotor",
            topology_role: "load"
        });
        connections.push(#{ left_path: "/Rover/Battery", right_path: path });
    }
    connections.push(#{ left_path: "/Rover/Battery", right_path: "/Rover/SolarPanel" });
    let net = #{
        components: components,
        connections: connections
    };
    let layout = synth::visual_layout(pin_facts(net), []);
    require(layout.members.len == 10, "large power layout lost a member");
    let motor_positions = [];
    for item in layout.members {
        if item.path.contains("/Motor_") {
            let key = item.x.to_string() + ":" + item.y.to_string();
            require(!motor_positions.contains(key), "large power layout overlaps motor members");
            motor_positions.push(key);
        }
    }
    require(motor_positions.len == 8, "large power layout lost a motor");
    let hub = synth::position(layout, "/Rover/Battery");
    require(hub.x == synth::HUB_X && hub.y == synth::BUS_Y,
        "large topology layout must anchor the highest-incidence member");
    for item in layout.members {
        if item.path != "/Rover/Battery" {
            let on_left = item.x < synth::power_rail_x();
            let on_right = item.x >= synth::BRANCH_FIRST_X;
            require(on_left || on_right,
                "topology branches must leave the bus on a declared side");
        }
    }
    require_no_overlap(layout, "/Rover/Battery",
        "large topology layout must keep every branch position distinct");
    let motor_x = [];
    let min_motor_y = 0;
    let max_motor_y = 0;
    let first_motor = true;
    for item in layout.members {
        if !item.path.contains("/Motor_") { continue; }
        if !motor_x.contains(item.x) { motor_x.push(item.x); }
        if first_motor {
            min_motor_y = item.y;
            max_motor_y = item.y;
            first_motor = false;
        } else {
            if item.y < min_motor_y { min_motor_y = item.y; }
            if item.y > max_motor_y { max_motor_y = item.y; }
        }
    }
    require(motor_x.len > 1,
        "repeated motors must use multiple compact columns");
    require(max_motor_y - min_motor_y <= synth::BRANCH_ROW_SPACING * 2,
        "repeated motors must stay within a compact grid height");
    let motor_wire = synth::power_bus_annotation(
        #{ left_path: "/Rover/Battery", right_path: "/Rover/Motor_0" },
        layout
    );
    let motor = synth::position(layout, "/Rover/Motor_0");
    let feeder = synth::branch_feeder_x(motor.x, synth::power_rail_x()).to_string();
    require(motor_wire.contains("{" + feeder + "," + synth::BUS_Y + "}")
        && motor_wire.contains("{" + feeder + "," + motor.y + "}"),
        "power wiring must use the motor bank feeder lane");
    require(motor_wire.contains("thickness=") && !motor_wire.contains("color="),
        "power routes keep their stroke and leave colour to the connector projection");
    true
}

fn test_multi_unit_layout_uses_local_coordinates() {
    let components = [];
    components.push(#{ path: "/Rig/Source_A", class: "LunCo.Electrical.Battery" });
    components.push(#{ path: "/Rig/Load_A", class: "LunCo.Electrical.DCMotor" });
    components.push(#{ path: "/Rig/Source_B", class: "LunCo.Electrical.Battery" });
    components.push(#{ path: "/Rig/Load_B", class: "LunCo.Electrical.DCMotor" });
    let connections = [];
    connections.push(#{ left_path: "/Rig/Source_A", right_path: "/Rig/Load_A" });
    connections.push(#{ left_path: "/Rig/Source_B", right_path: "/Rig/Load_B" });
    let net = #{};
    net.components = components;
    net.connections = connections;
    let unit_a_components = ["/Rig/Source_A", "/Rig/Load_A"];
    let unit_b_components = ["/Rig/Source_B", "/Rig/Load_B"];
    let unit_a = #{};
    unit_a.name = "NetworkUnit_1";
    unit_a.components = unit_a_components;
    let unit_b = #{};
    unit_b.name = "NetworkUnit_2";
    unit_b.components = unit_b_components;
    let units = [];
    units.push(unit_a);
    units.push(unit_b);
    let layout = synth::visual_layout(pin_facts(net), units);
    let source_a = synth::position(layout, "/Rig/Source_A");
    let source_b = synth::position(layout, "/Rig/Source_B");
    require(source_a.x == source_b.x && source_a.y == source_b.y,
        "independent unit diagrams must reuse their local coordinate system");
    require(synth::unit_position(layout, "NetworkUnit_1").x != synth::unit_position(layout, "NetworkUnit_2").x,
        "root unit instances must retain distinct positions");
    true
}

fn check(name) {
    let failure = "";
    try {
        Fn(name).call();
    } catch (error) {
        failure = name + ": " + error;
    }
    failure
}

fn on_start(me, ctx) {
    let checks = [];
    for name in ["test_repeated_power_components", "test_topology_roles_put_sources_opposite_loads",
                 "test_many_power_components", "test_multi_unit_layout_uses_local_coordinates"] {
        checks.push(check(name));
    }
    report_verdict(checks, "GENERATED ACAUSAL POLICY", "GENERATED_ACAUSAL_POLICY");
}
