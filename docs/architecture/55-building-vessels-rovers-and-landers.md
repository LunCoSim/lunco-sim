# 55 — Building Vessels, Rovers, and Landers: Architectural Guide

> Status: Active · Audience: anyone assembling a rover, lander, or satellite

The order of work and the rules that decide whether an assembly works. The full
procedure for wheeled vehicles is the
[`build-vehicle` skill](../../skills/build-vehicle/SKILL.md). Vehicle behaviour is in
[33](33-spacecraft-modeling.md), power networks in
[54](54-electrical-domain-and-modelica-libraries.md), landers in
[lander actuation](lander-actuation-modelica.md).

## Steps

1. **Reference parts.** Take the smallest reusable parts from `assets/components/` and
   `assets/vessels/sensors/`. A part file holds an interface and nameplate defaults and
   contains no vehicle path. The vehicle owns the topology: a rover with six motors
   references six motors; do not start from a four-motor network.
2. **Mount them.** See below.
3. **Group networks.** Apply `CollectionAPI:components` to the vehicle root, include the
   real part prims and connect their pins
   ([54 §2](54-electrical-domain-and-modelica-libraries.md#2-a-network-is-a-usd-collection)).
4. **Wire control.** Commands, sensors and actuators are connected ports. Continuous
   control is a `LunCo.GNC` or drivetrain model. Rhai handles mission events.
5. **Wire changing mass.** A tank publishes its mass. Connect it, with the COM and
   inertia, to the body's inputs. Nothing is copied without a wire.
6. **Prove it.** Run an acceptance scene (below).

The `model_authoring` Rhai library helps to inspect and plan. It returns plans only;
apply them through the [assembly editor](48-assembly-editor.md) review.

```rhai
let context = model_authoring::model_context(doc, "/Vehicle", "@root@");
let ready = model_authoring::readiness_report(doc, "/Vehicle", "@root@", policy);
let graph = model_authoring::port_graph(doc, "/Vehicle", "@root@");
```

`scene_recipe` plans the surrounding scene, `wiring_plan` the connections, and
`publish_component` prepares a part for an explicit Save As.

## Mounted parts

- A **fixed** part (battery, panel, lamp) belongs to the vehicle's rigid body. Give it
  mass and a collider, but no `PhysicsRigidBodyAPI`.
- A **moving** part has its own rigid body and the joint that attaches it, in the same
  asset.
- An unjointed body falls away in the first step although it stays in the USD tree. The
  lint `nested-body-no-joint` reports it.

## Asset frame and placement

A vehicle asset is Y-up, in metres, with −Z forward. The scene owns position and initial
heading; author the heading in one layer only. An `xformOp` that is not listed in
`xformOpOrder` does nothing, so check the composed order.

## Stability

A high centre of mass on grippy, low-gravity ground can tip a vehicle on a normal start.
That is load transfer, not solver noise. Check contact forces, friction, centre of mass
and inertia together. Do not widen the test limit or smooth the picture.

## Acceptance

A vehicle scene settles, drives through its real control path and checks: distance
travelled, tilt, that no part is missing or has moved on the body, enough fixed steps,
and power under load
([54 §2b](54-electrical-domain-and-modelica-libraries.md#2b-prove-a-photovoltaic-source-reaches-the-battery)).
