# 35 — Animate Perspective

> Status: Draft. The timeline editor is not built; the camera track is · Audience: contributors building the animation editor

The Animate perspective is a planned dock layout with a timeline: a time ruler, a playhead, one lane for each animated USD channel, a camera track and an event lane. This
document records what exists and the decisions that the editor must keep. [Camera paths](51-cinematic-camera.md) are a separate, finished contract.

## What exists

| Capability | Mechanism |
|---|---|
| Playhead with range, rate and loop | `Playback`, `ControlAnimation` in `lunco-time` |
| Preview clock for selected entities | `AnimationPreview`, `TimeBinding`, `ResolvedDomains` |
| Sampling of authored keys | `lunco-usd-bevy-animation`; key times from `UsdRead::time_sample_times` |
| Skeletons and blend shapes | `lunco-usd-bevy-skel`, from `UsdSkel` ([21](21-domain-usd.md#skeletons)) |
| Reversible key edits | `UsdOp::SetTimeSample`, `UsdOp::RemoveTimeSample` through `ApplyUsdOp`, with undo |
| Camera track | `lunco:activeCamera.timeSamples`, sampled by `lunco-usd-bevy-camera` |
| Camera shots of a mission | [`lib/shot_list.rhai`](../../assets/scripting/lib/shot_list.rhai): VIEWS say how a shot is framed, CUTS when it is on. Cuts read the mission step and never drive it |
| Events to jump to | `TelemetryEvent` |

**Missing:** the ruler and lanes, draggable keys and playhead, the event lane, baking, and the perspective itself.

## Camera track

```usda
def Scope "CameraTrack" {
    token lunco:activeCamera.timeSamples = {
        0:  "WideTrack",
        6:  "TrackCam",
        12: "DescentCam",
    }
}
```

- A value holds until the next key. A cut is instant, never a blend. Seeking backward selects the right camera.
- **The operator wins.** The track and `SetActiveCamera` are requests of the director. `SetUserCamera` and `ObserveAvatar` are choices of the operator and hold until
  `ResumeCameraDirector`, which applies the current cut again.

## Decisions

1. **USD for curves, OpenTimelineIO words for the edit.** Animated values are USD `timeSamples`. Cuts, clips, gaps and markers use OTIO's names. An `.otio` import and export may follow; it is not a second store.
2. **USD is the only store.** Keys, cuts and markers are written with `ApplyUsdOp`. `<twin>/timelines/*.json` stays the home of mission step sequences.
3. **Fixed beats are data; conditional beats stay in Rhai.** For a cut that waits for an event, start with a script that writes the key when the event arrives. A key tied to a named marker comes later, if needed.
4. **Scrub the preview, never the simulation.** The simulation tick only moves forward. The editor scrubs `AnimationPreview`; in a live run the timeline shows a read-only playhead. To scrub a physical descent, bake
   the run to `timeSamples` first.
5. **The panel is an HTML surface** with a `<diagram>`, and follows the [frame rules](42-ui-frame-discipline.md).

## Build order

1. Timeline panel with ruler and playhead, read-only.
2. Lanes for animated channels and the camera track, read-only.
3. Event lane with click to seek.
4. Drag, create and delete keys, with box selection and snapping.
5. Bake a live run.
6. OTIO import and export.

Open: camera blends between cuts, and one ruler for all or one per selected object.
