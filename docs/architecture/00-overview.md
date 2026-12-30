# 00 — LunCo Architecture Overview

> Status: Active · Audience: everyone — canonical entry point for architecture decisions
>
> **LunCo: virtual universe to design real space missions.**

## 1. What LunCo is

LunCo is a **system-level co-simulation platform** for **concept of operations
(CONOPS)** work. It simulates the system of systems, not one isolated physics
problem:

- **Behaviour**: how power, thermal, mechanical and control subsystems interact (Modelica, FMI 3).
- **Requirements and structure**: how the mission meets its engineering blueprint (SysML v2).
- **Scene composition**: how complex environments are assembled from parts (OpenUSD).
- **Operations**: how several people and programs work in one running simulation (WebTransport).

## 2. The Architectural Tiers

The **blueprint** (Documents) drives the **execution** (Runtime).

```
TIER 3  Views      scene tree · 3D viewport · diagrams · code editors · plots · telemetry
          │ observe, and send typed commands / document ops
          ▼
TIER 2  Runtime    ECS world · Avian physics · Modelica and FMU steppers · mounted USD stage
          │        environment providers · co-simulation wires · rendering
          │ projected from
          ▼
TIER 1  Documents  USD · Modelica · SysML · Rhai · Twin manifest        (source of truth)
```

- **Documents** are the durable source of truth and exist without a running simulation.
- **Runtime** is a projection of the documents plus simulation state. It is transient.
- **Views** never own domain state. An edit becomes a document op; a live
  interaction becomes a typed command.

## 3. Collaboration

- Authored edits are typed document ops in the Twin journal. Peers exchange
  journal entries and merge them by entry identity
  ([18](18-unified-journal-and-history.md)). There is no CRDT backend.
- The host is authoritative for simulation state. It replicates poses and
  velocities; clients predict the vessel they control
  ([sync architecture](../../crates/lunco-networking/SYNC_ARCHITECTURE.md)).
- Session roles are `Owner`, `Operator`, `Observer` and `AiAgent`.
- Users join and leave while the shared simulation keeps running.

## 4. The Composition Layer (OpenUSD)

**OpenUSD is the composition format, not the simulation engine.** It states what
exists and how it is structured; other owners give it behaviour:

- A prim represents a component. Standard schemas state geometry, materials, mass and joints.
- A program prim binds a Modelica model, a Rhai script or an FMU to that component.
- `inputs:` / `outputs:` attributes are ports, and an attribute connection is a wire.

A composed stage is inert: reading it starts nothing. Scenes stay readable in
other USD tools. See [21](21-domain-usd.md) and [54](54-electrical-domain-and-modelica-libraries.md).

## 5. Crate Layering

[`crates-index.md`](../crates-index.md) lists every crate. The layers are:

```
Apps            luncosim · luncosim-server · lunica
Networking      lunco-networking (transport) · -sync (replication) · -core (prediction state)
UI adapters     lunco-*-ui · lunco-ui (HTML surfaces, styling, input, dialogs)
Domains         lunco-modelica-* · lunco-usd-* · lunco-sysml* · lunco-fmi · lunco-cosim
                lunco-environment · lunco-celestial* · lunco-mobility · lunco-avatar* · lunco-scripting*
Framework       lunco-workbench* · lunco-doc · lunco-doc-bevy
Session / Twin  lunco-workspace · lunco-twin · lunco-storage
Core            lunco-core · lunco-core-runtime · lunco-core-session · lunco-command-contracts
                lunco-spatial · lunco-exposure-core
```

An upper layer may depend on a lower one. Two edges matter most:

- **The Framework layer sits above the Session layer.** `lunco-workbench`
  depends on `lunco-twin` and `lunco-workspace`. The Twin/Files browser is the
  separate `lunco-workbench-browser` crate.
- **`lunco-ui` and the domain crates never depend on each other.** Domain crates
  publish typed data and accept typed commands. The `lunco-*-ui` crates adapt
  one to the other. `scripts/check_ui_boundary.sh` enforces both directions; the
  rule is in [11 § 11](11-workbench.md).

The simulation runs without a window or GPU. Domain crates state appearance
intent, and only `lunco-render-bevy` names `bevy_pbr`
([render decoupling](render-decoupling.md)).

## 6. Built and planned

Built: USD + Modelica + FMU + Avian co-simulation, Rhai scripting, multiplayer,
experiments and parameter sweeps, SysML requirements and verification, terrain
and orbital scenes, the browser build.

Planned work and its priorities are in
[`engineering-backlog-and-standards.md`](engineering-backlog-and-standards.md).

## 7. Reading order for newcomers

Follow [`docs/README.md` → Reading order for newcomers](../README.md#reading-order-for-newcomers).
[`14-simulation-layers.md`](14-simulation-layers.md) is a design document for a
layer that is largely not built; read it as intent.
