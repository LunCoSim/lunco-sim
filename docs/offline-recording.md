# Offline Recording

How the engine renders a **deterministic, frame-exact image sequence** — the mechanism
that decouples Bevy's update loop from the system clock, and the rhai surface
(`prelude/recording.rhai` + `lib/shots.rhai`) that sequences shots on top of it.

- **Recorder:** `lunco-capture` — capture commands, GPU readback, frame pacing, and
  PNG/video sinks. `lunco-workbench` installs it for windowed hosts; the offscreen
  host installs the same capability without the workbench shell.
- **Prelude verbs:** [`prelude/recording.rhai`](../assets/scripting/prelude) —
  `shot_begin`, `shot_frame`, `shot_step`, `shot_end`, `recording_finish`, `shot_dir`.
- **Sequencer:** [`lib/shots.rhai`](../assets/scripting/lib/shots.rhai) — an episode as a
  task tree on the native behaviour-tree kernel.
- **Related:** [behaviour-trees.md](./behaviour-trees.md) (the kernel the sequencer runs
  on), [scripting-guide.md](./scripting-guide.md) (hooks, `cmd`/`query`),
  [architecture/19-unified-time-and-clock.md](architecture/19-unified-time-and-clock.md)
  (the clock this overrides),
  [architecture/51-cinematic-camera.md](architecture/51-cinematic-camera.md) (camera paths).

---

## 1. Why it exists

### Offline path-tracing samples

Settings → Graphics keeps raster rendering as its default and offers the
experimental reference path tracer without DLSS. Its positive sample target is
independent of output fps. A Twin may override preferences with
`[settings] "render.backend" = "path_tracer"` and
`"render.samples_per_pixel" = 128` in its manifest. The renderer validates
hardware and scene compatibility. Opaque standard materials are path traced, and so
are opaque WESL surfaces that declare `lunco.surface.v1`;
supported sorted transparent materials, including custom jet effects, are
composited by Bevy's native forward pass before early post-processing. They do
not enter path accumulation or secondary-ray reflections. Other opaque custom shaders,
alpha-tested standard materials and order-independent transparency block capture with an
explicit error. An error about a surface names its prim
(`` `/World/Tower/Deck` has the surface shader `lunco://shaders/deck.wesl`, which the path tracer cannot trace ``).
A material whose textures or shader source are still loading is waited for; one
that failed to load ends the take with the failure's text. A triangle without
area is not an error: no ray can hit it, and its corners get a stand-in normal
in the ray-tracing copy of the mesh. Hidden or zero-intensity lights do not
contribute to the selected scene view.

A sample counts only when every surface is in the ray-traced scene. While one is on its way
to the graphics card the picture waits, and then begins again without the incomplete frames.
The take ends with the prim path and the reason when a surface does not arrive, when its
scale flattens it (a scale of zero along one axis; along two or three nothing is left to
draw), or when the camera keeps moving during a held step. It also ends when the picture's
camera is not drawn at all.

What the path tracer draws of a scene:

| In the scene | Path tracer |
|---|---|
| `UsdPreviewSurface`: colour, roughness, metallic, emission, normal, as values or as `UsdUVTexture` pictures | traced. Roughness and metallic come from one picture, green and blue (the glTF packing); other wiring is refused when the scene loads |
| `doubleSided` | traced on both sides. A camera ray passes through the back of a one-sided surface, as the rasterizer culls it; any other ray that meets a back is shaded with the normal turned round |
| `primvars:st` | USD's: `t = 0` is the bottom row of the picture |
| A `Sphere`, `Cylinder` or `Cube` whose material connects `outputs:volume` to `lunco://shaders/uniform_medium.wesl` | traced as an even medium: `inputs:extinction` (1/m), `inputs:albedo` (0 to 1), `inputs:asymmetry` (-0.95 to 0.95), `inputs:emission` (cd/m2 per metre), in metres of the world. It dims, scatters and emits light, casts a shadow, shows in mirrors, may overlap others and may hold the camera. Refused by prim path: a value out of range, a flattened bound, `extinction` times the longest line inside over 128, a volume shader without a medium capability, this shader on `outputs:surface`. More than 32 visible media are refused with their number |
| The same with a volume shader that declares `lunco.medium.v1` ([Media given as functions](architecture/50-usd-driven-visuals.md#media-given-as-functions)) | traced like an even medium, with extinction, albedo, asymmetry and emission from its functions. Engine flames (`plume.wesl`) are such media: they emit only, so a mirror shows them and they light what is near. With `VolumeLightAPI` rays are sent toward a medium for its light, which gives less noise and the same mean. Fog of a cold tank, and dust and steam (`mist.wesl`, `smoke.wesl`) are such media too: they scatter light many times and throw shadows. The rays of the fog may cross `fog_per_m` times their length up to 256, which is 2.6 per metre in the bound of `tank_fog.usda`. The take waits while they compile; one that does not compile is refused with the prim, file and line. A geometry flattened to nothing holds no medium. A take ends with the prim path when a path met an extinction above the majorant, a value that is not a number or not allowed, a majorant times length over 256, or more than 512 steps in one medium, and when a path called the functions of all media 4096 times: the image would lack light |
| A see-through WESL surface on `outputs:surface` (`lunco:surface:additive`, opacity) | drawn over the traced picture, stopped by the traced opaque surfaces. Rays do not see it: no reflection, no shadow, no light from it |
| An opaque WESL surface whose shader declares `lunco.surface.v1` ([Surfaces given as functions](architecture/50-usd-driven-visuals.md#surfaces-given-as-functions)), such as `solar_panel.wesl` | traced: the function gives colour, roughness, metallic, normal, emission and holes at each point that a ray meets, from the inputs of the frame, also driven ones. Mirrors show it and light passes its holes. Its emission is found by scattered rays only: the mean is right, and a small bright surface gives grain, so light a scene with a lamp or an emissive `UsdPreviewSurface`. The take waits while the function compiles; one that does not compile, reads a texture or uses `dpdx`, `dpdy` or `fwidth` is refused with the prim, file and line. A take ends with the prim path when a path got a value that is negative or not a number, and with their number when rays met more than 64 holes |
| Any other opaque WESL surface, also LunCoSim's own globe | refused with the prim's path and the way out: give the shader the function `surface_at`, hide the prim for the take (`visibility = "invisible"`), or give it a standard (`UsdPreviewSurface`) material. A shader with its own vertex stage is always refused: the rays meet the mesh before the shader moves it |
| An alpha-tested standard material | refused with the prim's path |
| `DistantLight`, `DomeLight` with a latlong picture, and the sky of a site with air | traced. A WESL surface reads the same directional lights as under the rasterizer. A computed sky follows the Sun and the camera's height; each image waits for its own. With such a sky the air dims and lights the rays between surfaces too, so distant ground fades into the horizon, also in a mirror ([The sky of a body with air](architecture/50-usd-driven-visuals.md#the-sky-of-a-body-with-air)). The rasterizer draws the same haze before each surface, without shadows in it and without haze in mirrors |
| `SphereLight` (with a cone: spot) and `RectLight` | traced, with the power, cone and `lunco:light:range` of the rasterizer: a surface gets the same light from either renderer. Every light casts a shadow, a `DistantLight` too: `inputs:shadow:enable = false` is not honoured. What stands nearer to a point or spot light than the quality profile's `local_shadow_map_near_z` casts none. The lamp itself is not visible to a ray. A lamp with `rel lunco:light:standsFor` gives the light of the volume it names: while that volume is traced its own emission lights the scene and the lamp is left out; while it is hidden the lamp is traced. A `RectLight` texture is not drawn; the light keeps its flat colour and the finding `light-texture-unsupported` names it. A light with a value that is not finite is refused by name |
| Order-independent transparency | refused |
| Distance | rays reach 10^9 m, so the Moon is geometry like anything else. LunCoSim installs only the path tracer (`RaytracingScenePlugin` and `PathtracingPlugin`); the Bevy fork's realtime ray-traced passes are not installed and keep their own ray start offset and distances |
| The camera's lens (`fStop`, `focusDistance`) | traced: camera rays leave from the lens opening and meet in the focus plane, so depth of field costs nothing extra and needs no depth picture. The blur of see-through WESL surfaces drawn over the traced picture is not included. The take's start line in the log names the lens effects of its camera in either renderer: `lens effects: depth of field (f/2.8, focus at 72.00 m)`, or `lens effects: none` |
| A fine picture far away | sampled at full size (no mip levels yet), so it is grain until enough samples are gathered: raise `render.samples_per_pixel` |

After each logical image's fixed-step and participant barriers, the recorder
issues a fresh sampling revision and holds virtual time. The renderer gathers
samples for that revision; only a matching acknowledgement can admit the image.
Unsupported renderer intent or a GPU pipeline failure ends the armed/active
take through normal teardown and exposes `failure`; it does not wait forever.
Preparing material assets and shaders of the path tracer that still compile
remain a distinct `renderer_pending_reason`. A new
request clears the prior per-take failure. CLI zero-image failures exit with an
error. The next `1/fps` duration is admitted after the image lands. A take locks backend
and sample settings, and `GetOfflineRecordingStatus` exposes progress and the
latest saved image's sample count. More samples cost wall time, never physics
steps. Lights and media are ordered by prim path, so two runs of a take have the
same noise. A picture whose camera rays end behind more than 64 backs of
one-sided surfaces lacks light: the renderer counts those rays, and the paths that
met a limit or a wrong value in a medium, and a count ends the take with that reason. See the [qualification review](reviews/offline-path-tracing-2026-10-23.md)
for current runtime evidence and film compatibility limits.

Recording off the wall clock drops and duplicates frames: the renderer is at the mercy of
whatever else the machine is doing, and a stall becomes a visible hitch in the output.
Offline recording supplies one `1/fps` input duration per frame through the shared
transport. A held simulation advances only through explicit `StepSimulation`
requests. Frame numbering and capture completion determine shot sequencing.

The recorder saves the native update source before arming and restores it on
completion or cancellation, including requests cancelled before visual readiness.
Returning to automatic sampling uses the time owner's reanchoring operation:
elapsed time stays continuous and recording wall time creates no catch-up debt.

> **Wall-clock rate and output frame rate are fully decoupled.** Rendering faster changes
> only how long a capture takes, never what the video looks like — the output is locked to
> `fps` regardless of machine speed.

---

## 1a. One command in, one video out

The recording CLI arms through the same readiness gate and recorder state as the
commands below — never a parallel implementation:

Windowed UI recordings also require a clean rendered UI presentation. The
workbench publishes whether its current pass paints loading progress; the
render world acknowledges that clean revision after submission. `lunco-capture`
waits for both domain readiness and this acknowledgement before starting,
and checks them again before every image. Loading that returns during a take
holds the logical image without numbering a frame or admitting extra time.
This is a capture condition, not a hidden indicator or a post-production crop.
Hosts without a captured UI do not require the workbench acknowledgement.
`GetOfflineRecordingStatus` exposes `pending`, `startup_blocker`,
`ui_presentation_required` and `ui_presentation_ready` alongside the frame/cycle
receipt. A second start while a take owns the target is rejected without
changing its clock or output. Terminal readback, encoding and output failures
retire that take and are reported in `failure`.
Stopping a take releases its logical image request; an already-submitted
window screenshot is retained by Bevy until its own completion/cleanup. A
late image cannot advance or write into a later take.

```sh
# Windowed: record the live window once the scene's visuals are ready
luncosim --record-offline take.mp4 --record-fps 30

# Windowless (offscreen): full GPU render stack, NO window or workbench; renders into an
# offscreen target and EXITS BY ITSELF when the take drains
luncosim --api 4101 --offscreen --render-quality high \
  --record-offline take.mp4 --record-fps 30 --record-frames 300
```

| Flag | Meaning |
|---|---|
| `--record-offline <dir\|out.mp4>` | Arm recording; destination picks PNG sequence vs video (§3). |
| `--record-fps N` | Output frame rate (default 60). |
| `--record-frames N` | Stop automatically after N frames. |
| `--record-profile` | Log at the end where the take spent its time (§3, "Where a take spends its time"). |
| `--record-at T1,T2,...` | Take one picture at each of these simulation times instead of one every `1/fps`, then stop. Seconds since the scene's mission start, the `world_sim_s` a script reads; ascending. Nothing is drawn in between, so ten pictures of a ten-minute flight cost ten pictures. Picture `n` shows the last completed step at or before time `n`. The take fails if the first time has already passed when the scene is ready, or if a model compresses time inside itself: the engine sees scene seconds only. |
| `--record-cameras PRIM,PRIM,...` | Record these cameras in one run, one output for each (§3, "Several cameras in one take"). Needs `--offscreen`; not together with `--camera`. |
| `--record-signals PRIM.PORT,...` | Write these ports to a CSV beside the film, one row per picture (§3, "Signals beside the film"). |
| `--fresh-session` | Start without the Twin's saved session (open documents, layout, views, runtime edits) and leave the saved one unchanged, so a take does not depend on how the Twin was last used. |
| `--record-ui` | Show the labels of prims (`lunco:billboard`) and the Twin's own panels in the pictures. Without it a take shows the scene alone, and so does each picture of `--offscreen` (§3, "The interface in a take"). |
| `--windowed-ui` | Record the window as the user sees it, with its title bar, dock, panels and labels. |
| `--record-allow-sleep` | Let the computer go to sleep during the take. Without it a take holds the system's sleep inhibitor (`systemd-inhibit` on Linux, `caffeinate` on macOS), because a computer that sleeps loses the graphics device and with it the take. |
| `--offscreen` | Windowless GPU mode. The scene renders into an offscreen target image; the process exits when the recording drains. Also usable with `--api` for a windowless interactive instance (API `CaptureScreenshot` reads the offscreen target). |
| `--record-size WxH` | Offscreen target resolution (default 1280x720 — the windowed default, so offscreen takes match windowed ones). A value that is not two positive whole numbers ends the run with exit code 1 and a message; no other size is used in its place. |
| `--camera NAME` | The camera of the take: a camera's full USD prim path or its leaf name (`--camera Chase`, `--camera /World/Rig/Chase`). It is the operator's choice, as a pick in the Camera menu is: the scene's script (`SetActiveCamera`) and its camera track do not take the view back, so one scene gives a take for each of its cameras without a changed copy. It applies to the startup scene. A name that scene does not have ends the run with exit code 1 and the list of its cameras; no other camera is used in its place. Also works in a window. A script that itself issues the operator's command `SetUserCamera` still changes the view. |
| `--set PRIM.ATTRIBUTE=VALUE` | Start the scene with another value of an attribute it authors, for this run only (`--set /World/Rig/Chase.focalLength=85`, `--set /World/Display.inputs:view=Track`); several allowed. The value is USD text in the attribute's type; the quotes of a string or token may be left out. Nothing is written to the Twin: the value is an opinion in the session layer of the stage (doc 61, start values). A prim or attribute the scene does not author, or a value of another type, ends the run with exit code 1 and a message that names it. |
| `--record-encoder <x264\|card>` | Who compresses a direct video take: x264 on the processor (default) or the graphics card's encoder (§3, "Destination decides the format"). |
| `--render-quality <low\|balanced\|high>` | Explicit renderer quality for this process; the saved Graphics setting stays as it is. `high` is the highest shipped preset and raises shadow, sky-cubemap, lunar-terrain, LOD, and tessellation budgets. It does not replace shader sources authored by the USD scene. |

An unknown or misspelt option ends the launch with exit code 1 and names the closest
one, so a take is never recorded with a default in place of a mistyped option. An option
and its value are separate arguments. `luncosim --help` lists every option.

`CaptureScreenshot` rejects with `CommandRejected` while an offline take is
pending or active. The recorder owns its capture target for that interval;
competing window screenshots can cause Bevy to drop a capture and strand the
completed-cycle latch. Inspect a screenshot before the take or extract a frame
from the completed recording. Status and measurement queries remain available.

Before numbering frame 0, offscreen recording requires the selected camera's exact
image target to acknowledge all occupied opaque, alpha-masked, transmissive and
transparent color pipelines. A CLI request made at process startup keeps
ordinary virtual time only until the authored scenario has selected its explicit
presentation camera; otherwise the readiness gate would freeze the clock before
that startup command could run. Once the camera is bound, scene completion includes
queued projections and asynchronously generated meshes, so the recorder cannot
begin with a valid camera and an incomplete render participant set.

Scene test observers use the same separation: a Rhai test under
`assets/scenarios/tests/` is headless unless it declares
`const TEST_KIND = "graphics";`, `const TEST_KIND = "render-contract";`, or
`const TEST_KIND = "editor";`. The composed USD scene only binds that observer
through `LunCoProgramAPI`/`info:sourceAsset`; `luncosim test --list` uses the
declaration to route headless tests to the deterministic CPU runner, pixel
graphics tests to the offscreen recorder, render-contract tests to the
production offscreen host without a pixel readiness gate, and editor tests to
the production windowed host. A render-contract test is appropriate for a
negative shader/material diagnostic whose authored scene intentionally has no
valid color-phase item; it must still publish a real Rhai verdict. Editor-domain
tests are not valid offscreen captures because preview and selection ownership
is UI-gated.

The graphics runner selects `--render-quality high` by default. Set
`RENDER_QUALITY=balanced` or `RENDER_QUALITY=low` for a deliberate comparison.
The ordinary Summer Space School behavior scripts remain CPU/headless tests;
invoke an offscreen run when the acceptance criterion includes shadows, sky, or
lunar-surface appearance.

Offscreen has no workbench window, but it uses the shared viewport camera
selection and authored presentation policy. The capture image stands in for
the window: each authored presentation camera holds a lease on it
(`OffscreenPresentationLease`), and the selected one draws it itself, with its
own planetary LOD, floating render origin, projection, exposure, tonemapping,
MSAA, HDR, bloom and environment. There is no second camera. Ordinary image
cameras hold no lease and are not eligible for selection. The camera's format
comes from its look (`scene_camera_format`), as in a window; only the finished
picture is converted to the 8-bit capture image. With `--record-ui`, labels
authored with `lunco:billboard` are painted on the same camera, over the runtime
UI's free area (`lunco_luncosim_ui::offscreen_labels`).
Selection is never by entity order. A scene with no valid presentation camera fails the recording readiness contract
and reports the exact camera diagnostic instead of producing an incorrectly framed or
graded take.

### Terrain appearance fixtures

Graphics fixtures that review lunar terrain use the production DEM and shader path. The
repository-owned `assets/scenes/tests/terrain_shader_appearance.usda` fixture keeps the
DEM's absolute elevation datum and authors its camera at that same datum; a camera aimed
at elevation zero would validly produce a black, fully culled capture. The render runner
checks the resulting PNG's full-frame mean and standard deviation plus three horizontal
far/middle/near bands for independent tonal structure. This is a visual contract for
relief, not a substitute for `TerrainLodStatus` or a tile-residency diagnostic.

---

## 2. The three knobs — one writer each

Recording touches three independent pieces of engine state. **Each has exactly one
writer.** The failure this design exists to prevent is two systems writing the same knob,
with the last one each frame silently winning:

| Knob | Sole writer | Purpose |
|---|---|---|
| Simulation clock | `lunco-time` recording clock, granted by `drive_offline_clock` (in `Last`) | advance simulation time exactly `1/fps` per captured frame |
| `SimulationExecutionMode` | the recording clock, on hold/release | select `MaxSpeed` for the simulation host while the take is held, then restore the prior mode |
| `WinitSettings` | `sim_focus_pace` (`lunco-modelica-ui`) | apply the execution mode and decide whether the app may sleep |
| `Window::present_mode` | the recorder, on start/stop | uncapped (`AutoNoVsync`) while recording |

The recorder never writes `TimeUpdateStrategy`. While a take is armed it holds
the simulation's recording clock with `HoldRecordingClock`, which freezes
virtual time; after each landed image it grants one frame with
`AdvanceRecordingClock`. Both commands are simulation-owned, so in the native
window they cross to the simulation thread in order. `drive_offline_clock` runs
in `Last`, after every other system, and makes one decision per frame: grant,
capture or wait.

The clock applies one grant per simulation update and publishes
`RecordingClockState`. `lunco-time` admits each grant in full and drains at most
64 complete fixed cycles per host service pass. The clock reports `settled` only
once no grant is queued, no whole fixed cycle remains in `Time<Fixed>::overstep`
for a running transport, and no causal participant or progress hold keeps the
interval open. This preserves the logical frame through budget and causal holds,
including a 25 FPS frame at 64x. Completion uses transport intent and the shared
fixed-cycle accumulator rather than the effective virtual-clock pause state: a
causal hold can pause that clock with part of an image still queued. An explicit
user pause still permits a held camera shot. The recorder captures only a
settled clock that has applied every grant it sent, and only once its own World
presents the settled tick: the window advances its own clock by exactly the
seconds the simulation advanced and presents the latest snapshot unblended. The
rendered production `fixed_budget_recording.rhai` gate exercises this boundary
and rejects a readback with whole cycles pending.

> [!IMPORTANT]
> **To keep the app awake, select `MaxSpeed` through the execution policy and hold a
> continuous `lunco_core_runtime::FramePacingDemand` request — never write
> `WinitSettings` directly.**
> `sim_focus_pace` is the sole Winit writer and applies the policy every frame. An
> unattended capture has no focused window, so the continuous request keeps the
> capture loop running at the selected execution mode.

---

## 3. The pipelined advance / capture cycle

A picture is requested when the clock has settled on its step and this World presents
that step. The frame that requests it also grants the clock the step of the next
picture, so the simulation steps while the card draws. Up to three pictures are in
flight (`PICTURES_IN_FLIGHT`); each is read from its own copy of the frame that drew it
and they are written in the order they were asked for, so a picture always shows the
step it is numbered for. A path-traced picture and a window screenshot keep one in
flight: they need the step to stay until they are complete. So does a take without a
count of its own (`--record-frames`, `--record-at`), which a command ends: a shot of
`lib/shots.rhai` counts delivered pictures and then stops the take, and a stop retires
what is in flight.

- **GPU readback** snapshots pixels in the frame that requests the picture and delivers
  them at the next frame's extraction.
- **Encode and write** run on a thread of their own (`PictureWriter`). The main thread
  hands it the bytes the card returned, without a copy; the thread drops the padding of
  the rows and writes each picture to ffmpeg or to its PNG file, one after another, in
  the order the pictures were asked for.
- **Back-pressure:** the take waits for the encoder when three pictures are unwritten
  (`PICTURES_UNWRITTEN`), so its memory does not depend on the encoder's speed (a 4K
  picture is 33 MB). The clock gets no step meanwhile; no picture is dropped.
- **A failure of the encoder or the disk ends the take** with exit code 1. The log says
  how many pictures were written and repeats ffmpeg's own message (`No space left on
  device`).
- **A lost graphics device ends the take.** When the device is lost, or a picture cannot be
  read back from the card, the take stops, what is already written is finalized, and the log
  names the reason. An `--offscreen` run then exits with exit code 1. A screenshot or a
  measurement that waits for its picture fails with the same kind of message, and the API
  keeps answering. After a lost device, rendering does not come back in that process: start
  it again.

The consequence for anything sequencing shots: **several `FixedUpdate` ticks can elapse
per captured frame**, and the count varies with machine speed. See §5.

### One drawn frame per picture

A take is a batch job: a sequence of pictures, each of one settled simulation
step. Nothing in it is paced by time.

1. **Step.** The recorder grants the held clock `1/fps` (or the time to the
   next `--record-at` entry). The update that applies the grant runs all its
   fixed cycles: where a cycle awaits a co-simulated model, the host waits for
   the worker's answer and runs on, within its ordinary service slice of
   1/30 s. This is no rule of the recorder: every host without an interactive
   window services its admitted simulation time this way
   (`service_admitted_simulation`, `HostAwaitsReceipts`), whatever the
   execution mode or time source. A long seek to the first `--record-at` time
   therefore runs about 50 cycles an update, not one.
2. **Draw once.** The recorder decides in each frame whether it draws a
   picture (`admit_capture_views`). In the other frames the cameras of the
   capture image are switched off for the length of the hand-over to the
   renderer only (`extract_admitted_views` wraps the render World's
   extraction): Bevy admits a camera to a frame by `Camera::is_active`, and no
   schedule of the main World sees the flag changed.
3. **Grant the next step in the same frame.** The last picture a take asks for
   grants nothing, so the simulation ends on the step of the last picture.
4. **Read.** The render World waits for the card to finish what that frame
   submitted (`wait_for_the_card`), so the picture's copy is mapped in the
   frame that drew it and the card never holds a queue of frames.

A path-traced image needs many draws of one step, so its views stay on until
its samples are complete.

Two seconds of three 1920x1080 film shots at 30 pictures a second, High
quality profile, measured on an RTX 5060 Laptop with the card otherwise idle
(seconds a picture, app frames a picture):

| Loop | Lift-off, close | Ship catch, from below | Booster catch |
|---|---|---|---|
| One draw per picture, one step per app frame | 0.08 s, 4.2 | 0.19 s, 19.1 | 0.14 s, 22.7 |
| The update settles its grant | 0.09 s, 3.0 | 0.14 s, 3.3 | 0.09 s, 3.5 |
| The picture's frame grants the next step | 0.05 s, 1.1 | 0.09 s, 1.3 | 0.07 s, 1.4 |
| The authored camera is not drawn a second time | 0.04 s, 1.1 | 0.06 s, 1.3 | 0.05 s, 1.3 |
| One camera, one host service (the present design) | 0.03 s, 1.1 | 0.06 s, 1.3 | 0.05 s, 1.3 |

The seek to a first picture at 22 to 27 s of simulation time fell from 35 to
41 s to under one second. Of the last row a picture's frame spends 7 to 8 ms
in the app's schedules and 25 to 41 ms in its render, of which the card takes
16 to 28 ms; the largest timed pass is the transparent one with the
ray-marched flames and smoke (5 to 12 ms). 30 pictures a second in real time
is 33 ms a picture.

### A complete view in the frame that moved the camera

A camera that moves over streamed terrain needs other tiles, and those take four
passes: choose the cover, bake its tiles, bind their materials, publish them.
Interactively each pass is an app frame. A take runs the same steps
(`PresentationSettle`) again and again inside the frame whose step the picture shows,
after the cameras have their pose and before transforms and visibility
(`settle_terrain_views`), so that frame is the picture. It does this only when the
clock has arrived at the picture, not on the way of a long seek. What is not complete
after two seconds stays pending; the recorder then waits for it in further frames.

A wait for another thread sleeps. Work that ends raises the process's
`lunco_core_runtime::work_signal()`, which wakes the frame that waits; the frame
compares the signal's count with the one it read before it looked for results, so work
that ends in between is not slept over. A view that names the same unfinished work for
300 s ends the take with that name in the log.

### The same pictures each time

A picture depends on the scene and the step, not on the speed of the computer:

- the terrain's height certificate, which refines the choice of tiles, is computed on a
  worker; a take waits for it before its first picture;
- the time that shaders read (`globals.time`) is the simulation time of the picture in
  a take, not the time since the app started, so a flame flickers alike in each take.

`recording_repeats` in the render gate records a flight over terrain twice, the second
time on one processor core, and compares the files byte by byte. Coplanar faces of a
model can still differ in single pixels, because they are drawn in the order in which
they loaded; contacts of the physics engine can differ after a landing (§10).

Do not pace a take from outside (a CPU quota, a sleep) and do not record
lead-in pictures to cut off afterwards: neither is needed.

### The interface in a take

A film shows the scene alone. Labels of prims and panels are for the operator, so a
take leaves them out, from a window as with `--offscreen`; in the window they come
back when the take ends. `--record-ui` puts the Twin's own panels and the labels into
the pictures:

- Panels are those of the Twin's runtime UI manifest that are visible in the scene
  view. `--offscreen` has no workbench, so named gates count as open there and the
  perspective as `sandbox_view`. The application's own HTML surfaces are never
  in the picture. A take from a window also shows the workbench panels that float
  over the scene.
- `CaptureScreenshot` from `--offscreen` follows the same rule. From a window it
  shows the window.
- `--windowed-ui` records the whole window instead.
- `ToggleInputOverlay` is separate: a film's script turns the key-press readout on
  where it wants it.

The rule is `RuntimeUiAudience` in `lunco_ui`; the test scenes are
`offscreen_ui_drawn` and `recording_scene_alone`.

### Several cameras in one take

`--record-cameras /World/CamA,/World/CamB` records every listed camera from one
run of the scene:

```sh
luncosim --offscreen --scene scene.usda --record-offline out.mp4 \
  --record-frames 300 --record-cameras /World/CamA,/World/CamB
```

| `--record-offline` | Written |
|---|---|
| `out.mp4` | `out-CamA.mp4`, `out-CamB.mp4` |
| `out` | `out/CamA/frame_000000.png` ..., `out/CamB/frame_000000.png` ... |

- **One take, one clock.** A picture is asked for once, and the images of all
  cameras are read back from the frame that draws it. Pictures with the same
  number therefore show the same simulation step, and the outputs have equal
  picture counts: a picture is written when the images of all its cameras have
  arrived. `--record-frames` and `--record-at` count pictures of the take.
- `--record-signals` writes one file for the take, `out.csv` or
  `out/signals.csv`, with one row per picture number.
- **The first camera is the scene's selected camera**, chosen as `--camera`
  chooses it, and draws the capture image. Each other camera has a render camera
  on the same viewpoint with an image of the same size
  (`lunco_capture::record_cameras`), with the camera's own projection, exposure,
  lens and image effects, and its own terrain detail. Each further camera costs
  its render targets, its images on the way to the disk and its draw; the scene
  is loaded and simulated once.
- **What follows the first camera only:** with `--record-ui`, the Twin's panels and
  the billboard labels (they are drawn into its picture and no other), the level of detail of a planet's globe, the
  planet's shadow edge and the orbit marks. The render origin follows it too, so
  a camera very far from it is drawn with less position precision. The shadow
  maps' range is fitted to what all cameras of the take see. Put the camera that
  needs these first.
- **Refused before anything runs** (exit code 1): the list without
  `--record-offline` or `--offscreen`, together with `--camera`, a name that is
  not a full prim path, and two cameras with the same leaf name, also when only
  the case differs, because their files would collide.
- **Refused before the first picture** (exit code 1): a path the scene has no
  camera at, with the path and the scene's cameras in the message, and more than
  one camera with the path tracer, which gathers the samples of one camera.
- The take ends with an error if one of the cameras leaves the scene, or if a
  script's `SetUserCamera` takes the view away from the first camera.

### Signals beside the film

`--record-signals /World/Rover.speed,/World/Engine.thrust` writes the values of
these ports to `take.csv` beside `take.mp4`, or to `signals.csv` in a directory
of pictures. A signal is the full prim path, a `.` and the name of a port as
the Ports panel shows it: a model or script output, a joint's `angle`, or the
state of a body (`position_x`, `velocity_y`, `speed`, `quat_w`, `angvel_z`).

```text
picture,sim_s,wall_s,/World/Rover.speed,/World/Engine.thrust
0,0,0.004,0,1200
1,0.03333333333333333,0.061,0.0125,1200
```

- There is one row for each written picture. `picture` is its number in the
  take, `sim_s` its simulation time in seconds since the scene's mission start,
  and `wall_s` the real time from the start of the take to the request for it.
- The values are those of the simulation tick the picture shows, written as
  `f64` without rounding. A port whose owner computes in single precision (the
  state of a body) carries that precision. The World that simulates samples them in every update and stamps
  them with the tick; the recorder asks for a picture only when it has the
  sample of that tick.
- A prim or port the scene does not have ends the take before the first
  picture, with an error that names the signal, lists similar names, and an error
  exit. What the composed stage already rules out ends the run before the scene
  loads. In a scene whose scripts can still add prims, the early check only warns
  and the take ends when the scene is ready. A signal that disappears during the
  take ends it in the same way.
- A port that exists but has not produced a value yet leaves its field empty. A
  port that has no value in any picture is an error at the end of the take.
- The file is written when the take ends. A take that fails half way still
  writes the rows of the pictures it wrote.

### Where a take spends its time

`--record-profile` makes a take log, when it ends, what a picture cost:

- the lead-in to the first picture, in seconds and app frames;
- app frames a picture, split into frames that draw and frames that wait, each
  with its time in the app's schedules, its wait for the render and the card's
  share of that;
- the render of a drawn frame by stage (extracting, preparing, queueing,
  running the passes), and card and processor time by render pass. A pass that runs
  in a few frames, such as the filtering of a new sky, counts as its mean over all of
  the last frames (up to 120);
- what the recorder did in each frame (granted a step, waited for a fixed
  cycle, a co-simulated model, the presentation, the read-back, ...), so a
  frame that draws nothing names its reason;
- the cameras a picture draws, with order and target;
- the mean and longest step of each co-simulated model in its worker;
- what a picture costs the writer's thread: converting it, and handing it to the
  encoder or the file.

Five seconds (150 pictures) of a lunar landing and of a rover drive beside the ship, both
over streamed terrain, High quality, `--record-preset veryfast`, on an RTX 5060 Laptop
with a 32-thread processor. Each value is without the lead-in. *Before* is the recorder
that settled its terrain over several frames and wrote to ffmpeg on the main thread:

| Take | Before: s a picture, app frames | Now | What limits it now |
|---|---|---|---|
| Landing, 1920x1080 | 0.084 s, 4.9 (3.9 wait for looks) | 0.039 s, 1.1 | the app's frame (26 ms, of it the terrain's tiles) |
| Landing, 3840x2160 | 0.157 s, 5.3 (4.3 looks) | 0.073 s, 1.1 | drawing (54 ms on the card) |
| Rover, 1920x1080 | 0.051 s, 1.9 (0.9 looks) | 0.034 s, 1.0 | the app's frame (22 ms) |
| Rover, 3840x2160 | 0.187 s, 2.7 (1.7 looks) | 0.122 s, 1.2 | x264 (89 ms a picture; other programs used the processor) |

Where the time of a picture goes now, ms. The columns run beside each other, so they do
not add up: the app waits for the render only as long as it is not busy itself, and the
card's work is part of the render:

| Take | App's schedules | Then waits for the render | Card | Writer: x264 | Writer: card encoder | Frames that draw, that wait |
|---|---|---|---|---|---|---|
| Landing, 1920x1080 | 26 | 11 | 21 | 5 | | 1.0, 0.1 (looks) |
| Landing, 3840x2160 | 31 | 37 | 54 | 25 | 19 | 1.0, 0.1 (looks) |
| Rover, 1920x1080 | 22 | 11 | 20 | 5 | | 1.0, 0.0 |
| Rover, 3840x2160 | 36 | 52 | 71 | 89 | 69 | 1.0, 0.2 (encoder) |

Before, the landing's drawing frame at 4K spent 6 ms in the app and waited 101 ms for the
render, and 4.3 further frames waited for the looks.

A picture that waits for the read-back alone costs no app frame: the next one is asked
for meanwhile. The encoder's share grows with the load of the processor: with the
machine busy x264 needed 70 to 320 ms for a 4K picture, the card's encoder 19 to 69 ms.

A path-traced picture is one app frame for each sample. A 1920x1080 picture
of the booster catch at 128 samples takes 1.9 s (360 pictures in 11.6
minutes; 6.8 s a picture and 40.5 minutes before the work described here): a
sample's frame is 3 ms in the app's schedules and 13 ms on the card. The
card's share was 30 ms until two costs that no sample needs were taken out of
it:

- the dome light's environment filter (`lightprobe_*`, 8.8 ms): Bevy filters
  a generated environment again in every frame. A dome's cubemap does not
  change, so the dome withdraws its request once the renderer reports the
  filtered maps complete (`lunco_render::EnvironmentFiltered`) and keeps them.
  This holds for every renderer, not only the path tracer;
- the transparent pass (8.5 ms): flames and vapour are composited over the
  traced image and never enter the accumulation, so only the frame whose image
  the recorder reads composites them (`OfflineImageSampling::presents`).

What remains is the path tracer's own pass (`pathtracer` in the list of render
passes), the shadow maps (1.4 ms) and the acceleration structures (1.2 ms).

Rendering is pipelined: the app waits for a frame's render at the end of the
next frame, and the profile counts that wait for the frame that drew. Measure
with the card idle; another process on it adds to every number.

### Every object in the first picture

A windowless run compiles each render pipeline in the frame that first needs
it (`synchronous_pipeline_compilation`). With background compilation Bevy
leaves an object out of the frames drawn before its pipeline is ready, so a
body that first comes into view was missing from one picture and a depth-only
black silhouette in the next ones.

### Progress lines

Every five seconds a take logs how far it is:

```text
[offline-record] 29 pictures of 38 written, simulation time 23.167 s; the last took 0.22 s and 4 app frames
```

A picture that takes more than two seconds gets one line that says what it
waits for (the scene's visuals, the simulation's step, the card, the encoder). The take
ends with its totals:

```text
150 pictures in 19.0 s: 0.127 s and 2.1 app frames a picture (0.030 s in the app's own frames, 0.040 s waiting for the picture to be drawn, 0.053 s waiting for the scene's looks)
```

They include the lead-in. Each moment of the take counts once, so the shares add up:
the app's own frames step the simulation and ask for pictures; between two frames the
app waits for the drawing that runs beside it; any other frame counts for what it waited
for. The largest share says what to make cheaper.
`GetOfflineRecordingStatus` reports the same as `frames_last_picture` and
`seconds_last_picture`. A take that ends with fewer pictures than
`--record-frames` or `--record-at` asked for exits with an error.

### Destination decides the format

`output_dir` ending in `.mp4` / `.mkv` / `.mov` streams frames straight into a spawned
`ffmpeg` (H.264, one file, ~2 MB per 10 s at 720p instead of ~1.2 GB of PNGs); anything
else is a directory receiving a `frame_%06d.png` sequence. `ffmpeg` is probed before
arming a video take; if unavailable the request is rejected. Choose a PNG directory
explicitly to record a frame sequence. Each camera's output has its own encoder.

A film that is cut off at any moment, even by a killed process, plays up to the last
picture its encoder has written. A finished `.mp4` / `.mov` is copied once, without
encoding again, so that it has one ordinary index; this needs room for a second copy
for a moment.

`--record-encoder` says who compresses: `x264` on the processor (default: it works
on every computer), or `card`, the graphics card's encoder (`h264_nvenc`, then
`h264_vaapi`), which leaves the processor to the simulation. Each is tried with the size of
the take first. Without one that works x264 encodes the take, and a warning says so and
why.

---

## 4. Commands and queries

Fired from rhai as `cmd(name, #{…})` / `query(name)`; the full generated surface is in
[commands-reference.md](./commands-reference.md).

| Command | Params | Effect |
|---|---|---|
| `StartOfflineRecording` | `#{ output_dir: String, fps: i64 }` | Take over the virtual clock and begin step-by-step capture. `output_dir` ending in `.mp4`/`.mkv`/`.mov` streams to video (§3); else a PNG-sequence directory. |
| `StopOfflineRecording` | `#{}` | End or cancel capture and release the recording clock, restoring the prior update source and execution mode. |
| `StepSimulation` | `#{ hold: bool }` / `#{ steps: i64 }` | `hold` freezes/releases shared automatic admission; positive `steps` admit exact complete fixed cycles while held or user-paused, including physics, Modelica and simulation timers. |
| `ToggleInputOverlay` | `#{ enabled: bool }` | Show/hide the key-press readout (it is burnt into captured frames). |
| `CloseWindow` | `#{}` | Close the window and exit cleanly — what lets an unattended run terminate. |

```rhai
query("RecordingClockStatus")
// #{ held, grants, advanced_secs } — simulation-owned, synchronous

let id = request_query("GetOfflineRecordingStatus", #{});
// later update:
query_answer(id)
// #{ ok, status: "pending" | "ok", data: #{ active, frame_index,
//    is_waiting_for_frame, last_capture_sim_tick, last_capture_samples, … } }
```

Scenarios run in the simulation World. `RecordingClockStatus` reports the
simulation's recording clock: `held` from arming to stop, and `grants`, one per
landed image. `shot_frame()` reads it, so a frame callback runs in the
simulation update that applied the grant, before the clock can settle on the
next image. `GetOfflineRecordingStatus` is served where the recorder renders —
the window World in the native GUI — so a simulation script requests it and
reads the answer on a later update; a blocking `query()` of it is rejected
there.

> [!WARNING]
> **`query` returns the provider's data map UNWRAPPED** — there is no `#{status, data}`
> envelope — or `()` when the provider is missing or errored. Guard on a known key, never
> on a `status` field: reading a missing key in rhai yields `()`, so an envelope-shaped
> check (`st.status == "Ok"`) is true forever and stalls the sequence instead of erroring.
> `shot_frame()` returns `-1` as the honest "not recording yet". `query_answer` does
> carry `#{ ok, status }`.

---

## 5. Two invariants that fail silently

Both live in `prelude/recording.rhai` rather than in each scenario, because getting either
wrong looks exactly like a hang.

**1. Shot timing uses the recorder's completed-frame count.** The recorder
supplies one `1/fps` presentation interval per image. Automatic simulation uses
the shared accumulator; a frozen shot advances only by explicit fixed-cycle
requests. Callbacks run once for each pending image and never after the requested
count is complete. Capture waits for queued cycles and participant receipts.

**2. Shot sequencing uses `// @timing presentation`.** Its tasks, waits and
frame callbacks run on the presentation clock, including while shared simulation
admission is held. `StepSimulation` freezes physics, Modelica and simulation
timers together. Requested cycles use the normal fixed runner and honor scene
preparation, editor holds, participant barriers and terminal faults. Releasing
the manual hold retires pending requests; it does not alter user pause or rate.

**A held instant is one script step.** After the first grant of a take,
`on_tick` and the task tree of a presentation script run once for each
simulated instant, however many frames its picture takes: a path-traced picture
of 128 samples and a raster picture see the same script steps. They run again
at the same grant only if the simulation tick moves, as it does after
`shot_step()`. `on_event` is delivered in every frame. Before the first grant
(while the take is armed and during its first picture) and after the stop, the
scripts step in every frame, because they prepare the scene then. So a wait
inside a take ends at the next picture, and a script must not count its own
steps to measure how long a picture takes. The
`recording_presentation_hold.usda` scene test checks this.

---

## 6. The prelude verbs

| Verb | Meaning |
|---|---|
| `shot_begin(dir, fps, frozen)` | `StartOfflineRecording` into `dir` at `fps`, then `StepSimulation { hold: frozen }`. |
| `shot_frame()` | Frames captured so far in this shot, or `-1` if nothing is recording. |
| `shot_step()` | `StepSimulation { steps: 1 }` — advance a held world by exactly one shared simulation cycle. |
| `shot_end()` | `StopOfflineRecording`. |
| `recording_finish()` | Release the shared simulation hold, then `CloseWindow`. |
| `shot_dir(out, idx)` | `<out>/shot_NN/raw_frames` — **1-based and zero-padded** (`idx` 0 ⇒ `shot_01`). |

---

## 7. `frozen` — a determinism control, not an on/off switch for motion

This is the most commonly misread field in the whole surface.

> **`frozen: true` means physics advances ONLY by an explicit `shot_step()`, never by
> wall-clock.** It is not "this beat is motionless".

Three cases follow from that one rule:

| Beat | Result |
|---|---|
| `frozen: true`, no `frame` closure | Motionless. Physics is held and nothing steps it — a still under a voiceover. |
| `frozen: true` + a `frame` closure calling `shot_step()` | **Deterministically stepped**: exactly one sim step per captured frame, so the result is identical on any machine. |
| `frozen: false` | Physics free-runs on the virtual clock. Motion happens, but how much sim time elapses per captured frame is not pinned by the shot. |

The middle row is the reason for the **command, THEN step** ordering in a per-frame
closure:

```rhai
let fly = |m, f| {
    cmd("SetPorts", #{ target: m,
        writes: [["guidance_throttle", 0.6]], seq: 0, tick: 0 });
    shot_step();          // step AFTER commanding
};
```

Commanding before stepping means the setpoint this frame is the one the step integrates.
Reverse them and the step integrates the *previous* frame's setpoint, which is a one-frame
lag that varies with how the machine schedules ticks. **This ordering only means anything
under `frozen: true`** — with `frozen: false` there is no explicit step to order against.

> [!NOTE]
> **The word is used loosely elsewhere.** Scene comments and shot notes tend to say
> "frozen" to mean "motionless", which is the *first* row only. When reading an episode,
> check whether the beat also has a `frame` closure before concluding nothing moves.

---

## 8. The sequencer — `lib/shots.rhai`

An episode is a `seq` of shots on the native task-tree kernel
(`lunco-scripting-rhai-core/src/task_tree.rs`), which every scenario gets for free via `fn task(me, ctx)`.
**There is no `on_tick`** — the kernel advances the tree. `fn on_start(me, ctx)` still runs once.

```rhai
// @timing presentation
fn task(me, ctx) {
    import "/scripting/lib/shots" as shots;
    let out = "<episode>/shots";

    shots::episode([
        shots::shot(#{ out: out, idx: 0, frames: 200, frozen: true }),
        shots::shot(#{ out: out, idx: 1, frames: 300, frozen: true,
                       overlay: true, frame: fly }),
    ])
}
```

`shots::shot(spec)` fields:

| Field | Meaning |
|---|---|
| `out` | the episode's shots directory; `shot_dir(out, idx)` derives the rest |
| `idx` | 0-based shot index |
| `frames` | captured frames to hold the shot for (25 fps ⇒ 200 = 8 s) |
| `fps` | capture rate, default 25 |
| `frozen` | physics advances only by explicit `shot_step()` — see §7 |
| `overlay` | show the key-press readout; **only true on beats being flown**, since over a motionless shot it is an empty keyboard burnt into the frame |
| `begin` | optional `\|m\|`, runs once when the shot opens |
| `frame` | optional `\|m, f\|`, runs every tick with the recorder's frame index |

`shots::episode(list)` runs the shots in order, then appends `recording_finish()`.

### A shot ends after `frames` completed captures

The recorder increments `frame_index` after saving each image. A shot requesting
200 frames therefore writes exactly 200 images, numbered 0 through 199. The
per-frame callback receives those same indices, with no extra callback after
completion. A one-frame shot captures once before closing.

Production clock/capture checks use `shared_simulation_step.usda`, followed by
`RunScenarioAsset` for `shared_simulation_recording.rhai` in the same owned GPU
session. It checks coupled frame receipts for four-frame and one-frame takes,
plus a two-frame motionless take; inspect the encoded frame counts with ffprobe.
For cancellation before readiness, open and load the mesh-free
`modelica_initialization_network.usda` fixture, then run
`shared_simulation_recording_cancel.rhai`. It verifies the visual wait freezes
simulation and cancellation restores realtime task and simulation progress.

### Shot handoff is a handshake, not a bet on ordering

Closing a shot is not a bare `once(|m| shot_end())`. The kernel's `Sequence` ticks the next
child in the *same* tick a child succeeds, so a one-shot close would issue
`StopOfflineRecording` and the next shot's `StartOfflineRecording` in one tick with the
recorder's state machine in between. The close leaf instead holds until `shot_frame()`
reports "not recording" (`< 0`), making the handoff observable state rather than command
ordering.

### Task callback contract

Shot callbacks use the shared task contract: an anonymous closure with one
positional host id (`|me| ...`) or a named script callback (`Fn("name")`,
declared as `fn name(me)`). The driver supplies the persistent state map as the
bound `this` pointer for both forms, and the callback may call prelude verbs or
named helpers.

Imports used by a callback must be resolved through the normal scenario
execution context. Keep shot-library calls on the maintained prelude/library
surface rather than creating a second import or callback mechanism.

### The shot library follows the shared asset identity

```rhai
import "/scripting/lib/shots" as shots;
```

`lunco://scripting/lib/shots` is also valid. The Rhai asset loader resolves the
import through `lunco-assets` and declares it as a Bevy dependency, so the script
is ready before the task tree invokes its callback. A relative import stays under
the importing script's logical source; there is no project-wide Rhai preload.

> [!NOTE]
> **`lib/shots.rhai` is a temporary location.** It is campaign policy, not engine policy.
> It lives in the engine asset library only because consumers sit in separate twin roots
> and a twin root cannot import a sibling root. The durable fix is a shared twin root,
> which needs a way to register an extra root — roots arrive only via `TwinAdded` today,
> with no CLI flag and no environment variable. The module header carries the full note.

---

## 9. Driving a recording from a scene

A recording scene is self-contained: it carries its program as a `LunCoProgramAPI` child prim
and needs no external control loop (see
[scripting-guide.md § Persist it in the scene](./scripting-guide.md#persist-it-in-the-scene)).

```usda
def Xform "Vehicle" ( prepend references = @lunco://vessels/rovers/six_wheel_rover.usda@</SixWheelRover> )
{
    def Scope "Recorder" (prepend apiSchemas = ["LunCoProgramAPI"]) {
        uniform asset info:sourceAsset = @twin:/my_episode.rhai@
    }
}
```

> [!CAUTION]
> **Autoloading means loading the scene starts the recording.** A `LunCoProgramAPI` whose
> script calls `StartOfflineRecording` begins capturing — and overwriting the output
> directory — the moment the stage loads. Opening such a scene to inspect lighting or
> framing destroys the existing capture. To inspect without recording, load a
> non-recording variant of the scene, or deactivate the prim:
> ```usda
> over "Recorder" ( active = false ) {}
> ```

Relevant CLI flags (the full surface is in the [applications index](apps/README.md)):

| Flag | Effect |
|---|---|
| `--scene <path>` | Load a USD stage at startup — a relative or absolute filesystem path. The application services `load_startup_scene` resolves the containing directory as a Twin root, then mounts the canonical `twin://` address. |
| `--vertical` | Open the window at 540x960, for vertical output. An `--offscreen` take uses `--record-size` instead. |
| `--no-ui` | Run headless: no window and no GPU, so nothing can be recorded. For a take without a window use `--offscreen`. |
| `--api <port>` | REST control listener. Not needed for a scene-driven capture. |

---

## 10. Determinism checklist

A capture is reproducible only if every source of wall-clock dependence is pinned:

- **Time** — the recorder grants the held recording clock exactly `1/fps` per image.
- **Physics** — `frozen: true` plus one `shot_step()` per captured frame (§7). A
  free-running beat is not frame-reproducible.
- **Shot length** — driven off `shot_frame()`, never a tick counter (§5).
- **Terrain** — selection runs once per logical capture frame, and the recorder
  holds that frame's virtual time until the shared terrain-readiness status clears.
  On native hosts, cover preparation and tile baking stay asynchronous and mesh
  uploads are bounded per `Update`. Worker timing changes only the real time
  needed to produce a frame, not the simulation tick or captured LOD cover (§3, "The
  same pictures each time"). Web
  cover preparation still needs worker transport. This is distinct from the
  authored per-terrain `LodFrozen`, which stops re-selection outright.
- **Camera** — camera paths are evaluated once per render frame on the path's own clock;
  the earlier fixed-cadence + `overstep_fraction()` smoothing was **not** reproducible
  because the residual is wall-clock derived. See
  [51-cinematic-camera.md](architecture/51-cinematic-camera.md).
- **Contacts** — after bodies touch the ground, two runs of one scene can drift apart by
  centimetres in a minute. Take pictures that must match in one run
  (`--record-cameras`).
