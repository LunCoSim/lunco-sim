#!/usr/bin/env python3
"""Emit the external Panda reference CSV. Pass the pinned Menagerie Panda directory."""

import argparse
import copy
import csv
import hashlib
import itertools
import math
from pathlib import Path
import sys

import mujoco as mj
import numpy as np


# These three MJCF files define the scene, actuator order and keyframes.
MJCF = {
    "mjx_single_cube.xml": "333997ddcb065ff94871247fb2b96e1847119549bfba7a6db645fdb6cdc5199b",
    "mjx_scene.xml": "f44dbff11270469ba74bef5ee4349d8e483f85d1c0c1e7883fc84aabb73be3f5",
    "mjx_panda.xml": "0584e8f5e30a6b33125a9aeb6f03756490ad9fa0883563d1a24e6b8647662843",
}
RATES = (60, 500)
HZ = math.lcm(*RATES)
STEP = 0.05
TURN = 0.30


def load_model(folder):
    for name, digest in MJCF.items():
        if hashlib.sha256((folder / name).read_bytes()).hexdigest() != digest:
            raise ValueError(f"{name} differs from the reference scene")
    model = mj.MjModel.from_xml_path(str(folder / "mjx_single_cube.xml"))
    model.opt.timestep = 1 / HZ
    return model


def reset(model, key):
    data = mj.MjData(model)
    mj.mj_resetDataKeyframe(model, data, model.key(key).id)
    mj.mj_forward(model, data)
    return data


def advance(model, data, ticks):
    mj.mj_step(model, data, nstep=ticks)
    if data.warning.number.any() or not np.isfinite(data.qpos).all():
        raise RuntimeError(f"Invalid simulation at {data.time} s: {data.warning.number}")


def hold(model, data):
    start_z = data.site("gripper").xpos[2]
    advance(model, data, 2 * HZ)
    mj.mj_forward(model, data)
    # Oppose the weight of each hinge's entire distal subtree about its axis.
    bodies = model.jnt_bodyid[:7]
    weight = model.body_subtreemass[bodies, None] * model.opt.gravity
    moment = np.cross(data.subtree_com[bodies] - data.xanchor[:7], weight)
    analytic = -np.sum(data.xaxis[:7] * moment, axis=1)
    measured = data.qfrc_actuator[:7]
    return {
        "sag_j2_rad": data.qpos[1] - data.ctrl[1],
        "gripper_drop_m": start_z - data.site("gripper").xpos[2],
        "j2_hold_Nm": measured[1],
        "j2_analytic_Nm": analytic[1],
        "max_torque_error_Nm": np.max(np.abs(measured - analytic)),
    }


def step_response(model, held, joint):
    data = copy.copy(held)
    i = joint - 1
    data.ctrl[i] += STEP
    samples = np.empty(2 * HZ)
    for k in range(len(samples)):
        advance(model, data, 1)
        samples[k] = data.qpos[i]
    # The loaded equilibrium can differ from the commanded angle.
    end = samples[-1]
    outside = np.flatnonzero(np.abs(samples - end) > 0.02 * STEP)
    first = int(outside[-1]) + 1 if outside.size else 0
    if len(samples) - first < HZ // 5:
        raise RuntimeError(f"J{joint} lacks a 200 ms settled tail")
    return {
        f"j{joint}_overshoot_pct": 100 * (samples.max() - end) / STEP,
        f"j{joint}_settle_s": (first + 1) / HZ,
        f"j{joint}_final_bias_rad": end - data.ctrl[i],
    }


def move(model, data, rate, target, seconds, *, track=False):
    """Sample the same cubic at control boundaries, hold until the next boundary."""
    start = data.ctrl[:7].copy()
    count = rate * seconds
    ticks = HZ // rate
    squared = peak = 0.0
    for k in range(count):
        u = k / count
        data.ctrl[:7] = start + (target - start) * (u * u * (3 - 2 * u))
        if track:
            for _ in range(ticks):
                advance(model, data, 1)
                squared += np.sum((data.qpos[:7] - data.ctrl[:7]) ** 2)
                peak = max(peak, np.max(np.abs(data.qvel[:7])))
        else:
            advance(model, data, ticks)
    data.ctrl[:7] = target
    if track:
        return {
            "tracking_rms_rad": math.sqrt(squared / (7 * count * ticks)),
            "peak_speed_rad_s": peak,
        }


def relative_center(data):
    site = data.site("gripper")
    return site.xmat.reshape(3, 3).T @ (data.body("box").xpos - site.xpos)


def box_contacts(model, data):
    box = model.geom("box").id
    return {
        int(b if a == box else a)
        for (a, b), address in zip(data.contact.geom, data.contact.efc_address, strict=True)
        if address >= 0 and box in (a, b)
    }


def manipulate(model, rate, *, close=True):
    data = reset(model, "pickup")
    initial = data.body("box").xpos.copy()
    pickup = data.qpos[:7].copy()
    lift = pickup.copy()
    lift[1] -= 0.22
    carry = lift.copy()
    carry[0] += TURN
    place = pickup.copy()
    place[0] += TURN
    floor = model.geom("floor").id
    pads = {model.geom(side + "_finger_pad").id for side in ("left", "right")}

    # Hold the recorded pickup posture while closing, without resetting the box.
    data.ctrl[:7] = pickup
    if close:
        data.ctrl[7] = 0
    advance(model, data, HZ // 2)
    mj.mj_forward(model, data)
    grasped = pads <= box_contacts(model, data)
    baseline = relative_center(data)
    move(model, data, rate, lift, 1)
    advance(model, data, HZ // 4)

    def clear_of_floor():
        return (box_contacts(model, data) == pads
                and data.body("box").xpos[2] >= initial[2] + 0.05)

    # mj_step leaves contacts at the start of the step. Include the endpoint too.
    lifted = grasped
    for _ in range(HZ // 4):
        advance(model, data, 1)
        lifted = lifted and clear_of_floor()
    mj.mj_forward(model, data)
    lifted = lifted and clear_of_floor()
    box = data.body("box")
    result = {
        "lift_success": lifted,
        "slip_m": np.linalg.norm(relative_center(data) - baseline) if grasped else None,
        **dict(zip(("lift_x_m", "lift_y_m", "lift_z_m"), box.xpos, strict=True)),
        **dict(zip(("lift_qw", "lift_qx", "lift_qy", "lift_qz"), box.xquat, strict=True)),
    }

    move(model, data, rate, carry, 1)
    mj.mj_forward(model, data)
    carried = lifted and clear_of_floor()
    move(model, data, rate, place, 1)
    advance(model, data, HZ // 2)
    mj.mj_forward(model, data)
    held_at_release = carried and pads <= box_contacts(model, data)
    data.ctrl[7] = model.key("pickup").ctrl[7]
    advance(model, data, HZ // 2)
    move(model, data, rate, carry, 1)
    advance(model, data, HZ)
    mj.mj_forward(model, data)
    # J1 is a world-Z yaw. Rotate the original center and use the resting height.
    rotation = np.empty(4)
    goal = np.empty(3)
    mj.mju_axisAngle2Quat(rotation, np.array([0., 0., 1.]), TURN)
    mj.mju_rotVecQuat(goal, initial, rotation)
    goal[2] = model.geom("box").size[2]
    result.update({
        "released_on_floor": held_at_release and box_contacts(model, data) == {floor},
        "place_error_m": np.linalg.norm(box.xpos - goal),
        "tilt_deg": np.degrees(np.arccos(np.clip(box.xmat[8], -1, 1))),
    })
    return result


def measure(model, gravity, armature, rate):
    model.opt.gravity[2] = -gravity
    model.dof_armature[:7] = armature
    # Recompute reference inertias and constraint weights after changing the rotors.
    mj.mj_setConst(model, mj.MjData(model))
    data = reset(model, "home")
    row = {
        "mujoco": mj.mj_versionString(),
        "gravity_m_s2": gravity,
        "armature_kg_m2": armature,
        "control_Hz": rate,
        "steps_per_control": HZ // rate,
    }
    row.update(hold(model, data))
    for joint in (4, 6):
        row.update(step_response(model, data, joint))
    row.update(move(model, data, rate, model.key("pickup").ctrl[:7], 2, track=True))
    row.update(manipulate(model, rate))
    negative = manipulate(model, rate, close=False)
    if negative["lift_success"] or negative["released_on_floor"]:
        raise RuntimeError("Open fingers passed the grasp test")
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("panda", type=Path)
    model = load_model(parser.parse_args().panda)
    cases = itertools.product((9.81, 1.62), (0.1, 0.0), RATES)
    rows = [measure(model, *case) for case in cases]
    writer = csv.DictWriter(sys.stdout, fieldnames=rows[0].keys(), lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)


if __name__ == "__main__":
    main()
