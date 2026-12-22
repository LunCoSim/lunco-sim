#!/usr/bin/env python3
"""Record several LunCoSim takes on a rented GPU machine and, if asked, cut them
into a film with voice, music and captions. Upload the results to Backblaze B2,
report, and destroy the machine.

It runs ON the machine (Vast.ai, ubuntu:24.04, NVIDIA_DRIVER_CAPABILITIES=all),
as root, from the instance's start command. Nobody logs in. From the environment:

  JOB        JSON, see below
  DONE_URL   gets one POST with the report
  LIFE       seconds this machine may live
  HOST_ID    optional: the Vast.ai host, repeated in the report
  CONTAINER_ID, CONTAINER_API_KEY   set by Vast.ai, valid for this machine only

  {"fps": 30, "size": "1920x1080", "quality": "high", "release": "",
   "passes": [{"uploadUrl": "...", "authorizationToken": "..."}],
   "takes": [{"name": "wide", "scene": "scenes/x.usda", "seconds": 20,
              "file": "takes/wide.mp4"}],
   "film": {"file": "films/x.mp4", "music": "https://...", "music_lufs": -34,
            "shots": [{"clip": "wide", "start": 3, "seconds": null,
                       "line": "Spoken words.", "voice": "https://..."}]}}

`release` empty means the newest nightly of LunCoSim/lunco-sim-updates. `passes` are answers of B2's
b2_get_upload_url: they can only add files to one bucket, for 24 hours. A shot's
`clip` is the name of a take of this job or a link to a stored one. Without
`seconds` a shot lasts as long as its line needs.

The report: {ok, fault, error, takes: [{name, ok, error, file, ...}], film,
gpu, release, machine, host, seconds}. `fault` means the machine is to blame and
the same job may work on another one. A failed take does not stop the others.
Beside every video goes a small copy for chats, NAME-preview.mp4.

The owner of the machine can read all of this: never pass an account key or a
private Twin. `cloud_job.py --local FOLDER` cuts the film from the clips in
FOLDER, without recording, uploading or destroying anything.
"""

import hashlib
import json
import os
import re
import signal
import subprocess
import sys
import time
import urllib.parse
import urllib.request
from pathlib import Path

NIGHTLIES = "LunCoSim/lunco-sim-updates"   # versioned releases are in LunCoSim/lunco-sim
ASSET = "LunCoSim-Linux-x86_64.AppImage"
PACKAGES = ("ca-certificates curl ffmpeg vulkan-tools libvulkan1 libegl1 libgl1 libx11-6 "
            "libxext6 libxkbcommon0 libudev1 libcap2 libasound2t64").split()
SETUP = 300          # seconds for the packages, and for the build: slower is a faulty machine
STALL = 240          # seconds without any output before a recording is given up
LEAD, TAIL = 0.2, 0.4   # silence before and after a spoken line
VOICE_LUFS = -14
STARTED = time.time()


class Failed(Exception):
    pass


class MachineFault(Failed):
    pass


def run(*cmd, timeout=1800):
    r = subprocess.run([str(c) for c in cmd], capture_output=True, text=True, timeout=timeout)
    if r.returncode:
        raise Failed(f"{Path(str(cmd[0])).name}: {(r.stderr or r.stdout)[-600:].strip()}")
    return r.stdout, r.stderr


def fetch(url, dest):
    run("curl", "-fsSL", "--retry", 3, "-o", dest, url)
    return dest


# ── The machine and the build ────────────────────────────────────────────────
def prepare(work, record):
    try:
        os.environ["DEBIAN_FRONTEND"] = "noninteractive"
        run("apt-get", "-o", "DPkg::Lock::Timeout=180", "install", "-y", "-qq",
            "--no-install-recommends", *(PACKAGES if record else ["ca-certificates", "curl", "ffmpeg"]), timeout=SETUP)
        if not record:
            return None
        r = subprocess.run(["vulkaninfo", "--summary"], capture_output=True, text=True, timeout=60)
        gpu = re.search(r"deviceName\s*= (NVIDIA.*)", r.stdout)
        if not gpu:
            raise Failed("no NVIDIA Vulkan device: " + (r.stderr or r.stdout)[-300:])
        return gpu.group(1).strip()
    except (Failed, subprocess.TimeoutExpired) as e:
        raise MachineFault(f"preparing the machine: {e}") from e


def install(work, release):
    api = "https://api.github.com/repos"
    urls = [f"{api}/{NIGHTLIES}/releases?per_page=10"]
    if release:
        urls = [f"{api}/{r}/releases/tags/{release}" for r in (NIGHTLIES, "LunCoSim/lunco-sim")]
    releases = []
    for url in urls:
        try:
            got = json.loads(run("curl", "-fsSL", "--retry", 5, url)[0])
            releases += got if isinstance(got, list) else [got]
        except Failed as e:
            if "404" not in str(e):
                raise MachineFault(f"reading the releases: {e}") from e
    found = [(r["published_at"], r["tag_name"], a) for r in releases for a in r["assets"]
             if a["name"] == ASSET and (release or r["tag_name"].startswith("nightly-"))]
    if not found:
        raise Failed(f"no {ASSET} in release '{release or 'newest nightly'}'")
    _, tag, asset = max(found, key=lambda f: f[0])
    try:
        app = work / "app"
        run("curl", "-fsSL", "--retry", 3, "-o", app, asset["browser_download_url"], timeout=SETUP)
    except (Failed, subprocess.TimeoutExpired) as e:
        raise MachineFault(f"downloading LunCoSim: {e}") from e
    if hashlib.sha256(app.read_bytes()).hexdigest() != (asset.get("digest") or "").removeprefix("sha256:"):
        raise MachineFault("downloading LunCoSim: wrong checksum")
    app.chmod(0o755)
    subprocess.run([str(app), "--appimage-extract"], cwd=work, check=True, stdout=subprocess.DEVNULL)
    return tag, work / "squashfs-root/usr/bin"


# ── One take ─────────────────────────────────────────────────────────────────
def record(home, take, job, dest):
    frames = round(take["seconds"] * job["fps"])
    if not (home / "assets" / take["scene"]).is_file():
        raise Failed(f"{take['scene']} is not in this build")
    log = dest.with_suffix(".log")
    with log.open("w") as out:
        p = subprocess.Popen(
            ["./luncosim", "--offscreen", "--render-quality", job["quality"], "--scene", take["scene"],
             "--record-offline", str(dest), "--record-preset", "medium", "--record-fps", str(job["fps"]),
             "--record-frames", str(frames), "--record-size", job["size"]],
            cwd=home, stdout=out, stderr=subprocess.STDOUT)
        try:
            seen, since = None, time.time()
            while p.poll() is None:
                time.sleep(2)
                now = (log.stat().st_size, dest.stat().st_size if dest.exists() else 0)
                if now != seen:
                    seen, since = now, time.time()
                if time.time() - since > STALL:
                    raise Failed(f"LunCoSim stopped making progress: {tail(log)}")
        finally:
            if p.poll() is None:
                p.kill()
                p.wait()
    if p.returncode:
        raise Failed(f"LunCoSim exited with {p.returncode}: {tail(log)}")
    got = probe(dest)["frames"]
    if got != frames:
        raise Failed(f"expected {frames} frames, got {got}")
    return frames


def tail(log):
    return re.sub(r"[^\x20-\x7e\n]", "", log.read_text(errors="replace"))[-600:]


def probe(path):
    out, _ = run("ffprobe", "-v", "error", "-count_packets", "-select_streams", "v:0", "-show_entries",
                 "stream=width,height,avg_frame_rate,nb_read_packets", "-of", "json", path)
    s = json.loads(out)["streams"][0]
    top, bottom = map(int, s["avg_frame_rate"].split("/"))
    return {"width": s["width"], "height": s["height"], "fps": round(top / bottom, 3), "frames": int(s["nb_read_packets"])}


def warnings(path):
    """Things a person should look at. They are not errors."""
    _, err = run("ffmpeg", "-hide_banner", "-nostats", "-i", path, "-an", "-vf",
                 "scale=480:-2,blackdetect=d=0.5:pix_th=0.05,freezedetect=n=-60dB:d=3", "-f", "null", "-")
    found = [f"black picture at {a} s for {b} s"
             for a, b in re.findall(r"black_start:([\d.]+).*?black_duration:([\d.]+)", err)]
    starts = re.findall(r"freeze_start: ([\d.]+)", err)
    lengths = re.findall(r"freeze_duration: ([\d.]+)", err)
    for i, at in enumerate(starts):
        found.append(f"nothing moves from {float(at):.1f} s " +
                     (f"for {float(lengths[i]):.1f} s" if i < len(lengths) else "to the end"))
    return found[:12]


def preview(path):
    """A copy small enough to post in a chat: 1280 wide or less and under 24 MB."""
    seconds = seconds_of(path)
    rate = min(3000, int(23 * 8 * 1000 / seconds) - 110)   # kbit/s for the picture
    if rate < 100:
        raise Failed("too long for a preview")
    side = 1280 if rate >= 700 else 854
    dest = path.with_name(path.stem + "-preview.mp4")
    run("ffmpeg", "-y", "-v", "error", "-i", path, "-vf",
        f"scale='if(gte(iw,ih),min({side},iw),-2)':'if(gte(iw,ih),-2,min({side},ih))'",
        "-c:v", "libx264", "-preset", "medium", "-crf", 23, "-maxrate", f"{rate}k", "-bufsize", f"{rate}k",
        "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "96k", "-movflags", "+faststart", dest)
    return dest


# ── The film ─────────────────────────────────────────────────────────────────
def seconds_of(path):
    return float(run("ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", path)[0])


def loudness(path):
    _, err = run("ffmpeg", "-hide_banner", "-nostats", "-i", path, "-vn", "-af", "ebur128=peak=true", "-f", "null", "-")
    summary = err[err.rindex("Summary:"):]
    return (float(re.search(r"I:\s+(-?[\d.]+|-inf)", summary).group(1)),
            float(re.search(r"Peak:\s+(-?[\d.]+|-inf)", summary).group(1)))


def srt_time(t):
    ms = round(t * 1000)
    return f"{ms // 3600000:02}:{ms // 60000 % 60:02}:{ms // 1000 % 60:02},{ms % 1000:03}"


def captions(spoken):
    """[(start, seconds, text)] → SRT with at most two lines of 42 characters."""
    out = []
    for start, length, text in spoken:
        rows = [""]
        for word in text.split():
            if rows[-1] and len(rows[-1]) + 1 + len(word) > 42:
                rows.append("")
            rows[-1] = f"{rows[-1]} {word}".strip()
        blocks = ["\n".join(rows[i:i + 2]) for i in range(0, len(rows), 2)]
        total = sum(map(len, blocks))
        for block in blocks:
            end = start + length * len(block) / total
            out.append(f"{len(out) + 1}\n{srt_time(start)} --> {srt_time(end)}\n{block}\n")
            length, total, start = length - (end - start), total - len(block), end
    return "\n".join(out)


def cut(film, job, clips, work):
    fps = job["fps"]
    width, height = map(int, job["size"].split("x"))
    known, inputs, chains, spoken, lines = {}, [], [], [], []
    at = 0
    for n, shot in enumerate(film["shots"], 1):
        name = shot["clip"]
        if name not in clips:
            if not name.startswith("https://"):
                raise Failed(f"shot {n}: there is no clip {name}")
            clips[name] = fetch(name, work / f"clip{n}.mp4")
        clip = clips[name]
        info = known.setdefault(name, probe(clip))
        if info["fps"] != fps:
            raise Failed(f"shot {n}: the clip has {info['fps']} frames per second, the film {fps}")
        if info["width"] * height != info["height"] * width:
            raise Failed(f"shot {n}: the clip is {info['width']}x{info['height']}, the film {width}x{height}")
        need = 0
        if shot.get("voice"):
            voice = fetch(shot["voice"], work / f"voice{n}.mp3")
            length = seconds_of(voice)
            need = LEAD + length + TAIL
        seconds = shot.get("seconds") or max(2.0, need)
        if seconds + 0.001 < need:
            raise Failed(f"shot {n}: the line needs {need:.1f} s, the shot has {seconds:.1f} s")
        first, count = round(shot.get("start", 0) * fps), round(seconds * fps)
        if first + count > info["frames"]:
            raise Failed(f"shot {n}: it needs the clip until {(first + count) / fps:.1f} s, "
                         f"the clip ends at {info['frames'] / fps:.1f} s")
        i = len(inputs)
        inputs.append(clip)
        chains.append(f"[{i}:v]trim=start_frame={first}:end_frame={first + count},setpts=PTS-STARTPTS,"
                      f"scale={width}:{height}:flags=lanczos,setsar=1,format=yuv420p[v{i}]")
        if need:
            spoken.append((at / fps + LEAD, voice))
            lines.append((at / fps + LEAD, length, shot["line"]))
        at += count
    total = at / fps

    # Voice at one level, music quiet at a constant level under it: no ducking.
    sound = None
    parts = []
    if spoken:
        bus = work / "voice.wav"
        graph = [f"[{i}:a]aresample=48000,aformat=channel_layouts=stereo,adelay={round(s * 1000)}:all=1[a{i}]"
                 for i, (s, _) in enumerate(spoken)]
        graph.append("".join(f"[a{i}]" for i in range(len(spoken))) +
                     f"amix=inputs={len(spoken)}:normalize=0,apad,atrim=0:{total}[out]")
        run("ffmpeg", "-y", "-v", "error", *sum((["-i", v] for _, v in spoken), []),
            "-filter_complex", ";".join(graph), "-map", "[out]", bus)
        parts.append((bus, VOICE_LUFS, ""))
    if film.get("music"):
        music = fetch(film["music"], work / "music")
        parts.append((music, film.get("music_lufs") or (-34 if spoken else -20),
                      f",afade=t=out:st={max(0, total - 2):.3f}:d=2"))
    if parts:
        sound = work / "sound.wav"
        graph = []
        for i, (path, target, more) in enumerate(parts):
            level = loudness(path)[0]
            if level < -69:
                raise Failed("the voice or the music is silent")
            graph.append(f"[{i}:a]aresample=48000,aformat=channel_layouts=stereo,atrim=0:{total},"
                         f"volume={target - level:.2f}dB{more}[p{i}]")
        graph.append("".join(f"[p{i}]" for i in range(len(parts))) +
                     f"amix=inputs={len(parts)}:normalize=0,alimiter=limit=0.84:level=disabled,apad,atrim=0:{total}[out]")
        loops = sum((["-stream_loop", "-1", "-i", p] if p.name == "music" else ["-i", p] for p, _, _ in parts), [])
        run("ffmpeg", "-y", "-v", "error", *loops, "-filter_complex", ";".join(graph), "-map", "[out]", sound)

    dest = work / "film.mp4"
    chains.append("".join(f"[v{i}]" for i in range(len(inputs))) + f"concat=n={len(inputs)}:v=1:a=0[v]")
    audio = ["-i", sound] if sound else ["-f", "lavfi", "-t", total, "-i", "anullsrc=r=48000:cl=stereo"]
    run("ffmpeg", "-y", "-v", "error", *sum((["-i", c] for c in inputs), []), *audio,
        "-filter_complex", ";".join(chains), "-map", "[v]", "-map", f"{len(inputs)}:a", "-r", fps,
        "-c:v", "libx264", "-preset", "slow", "-crf", 17, "-pix_fmt", "yuv420p",
        "-c:a", "aac", "-b:a", "256k", "-movflags", "+faststart", dest, timeout=7200)
    got = probe(dest)["frames"]
    if got != at:
        raise Failed(f"the film has {got} frames, expected {at}")
    result = {"frames": at, "film_seconds": round(total, 2), "shots": len(inputs), "warnings": warnings(dest)}
    if sound:
        result["loudness_lufs"], result["peak_db"] = loudness(dest)
    srt = None
    if lines:
        srt = work / "film.srt"
        srt.write_text(captions(lines), encoding="utf-8")
    return dest, srt, result


# ── Upload, report, end ──────────────────────────────────────────────────────
def upload(path, name, kind, passes):
    sha = hashlib.sha1(path.read_bytes()).hexdigest()
    for attempt in range(4):
        # Secrets go to curl on stdin, so they never show in the process list.
        p = passes[attempt % len(passes)]
        head = (f"Authorization: {p['authorizationToken']}\nX-Bz-File-Name: {urllib.parse.quote(name)}\n"
                f"X-Bz-Content-Sha1: {sha}\nContent-Type: {kind}\n")
        r = subprocess.run(["curl", "-sS", "-X", "POST", "-H", "@-", "-T", str(path), p["uploadUrl"]],
                           input=head, capture_output=True, text=True)
        try:
            answer = json.loads(r.stdout)
        except ValueError:
            answer = {"message": r.stderr.strip()[-200:]}
        if answer.get("contentSha1") == sha:
            return path.stat().st_size
        time.sleep(5 * (attempt + 1))
    raise Failed(f"uploading: {answer.get('status', '')} {answer.get('code', '')} {answer.get('message', '')}")


def deliver(path, name, item, job):
    item["bytes"] = upload(path, name, "video/mp4", job["passes"])
    item["file"] = name
    try:
        small = name.removesuffix(".mp4") + "-preview.mp4"
        upload(preview(path), small, "video/mp4", job["passes"])
        item["preview"] = small
    except Failed as e:
        item["warnings"].append(f"no preview: {e}")


def work_through(job, work, report):
    takes, film = job.get("takes") or [], job.get("film")
    report["gpu"] = prepare(work, bool(takes))
    if takes:
        report["release"], home = install(work, job.get("release"))
    clips = {}
    for take in takes:
        item = {"name": take["name"], "scene": take["scene"], "ok": False}
        report["takes"].append(item)
        began = time.time()
        try:
            dest = work / f"take{len(report['takes'])}.mp4"
            item["frames"] = record(home, take, job, dest)
            item["record_seconds"] = round(time.time() - began)
            item["warnings"] = warnings(dest)
            deliver(dest, take["file"], item, job)
            item["ok"] = True
            clips[take["name"]] = dest
        except Failed as e:
            item["error"] = str(e)
    if film:
        item = report["film"] = {"ok": False}
        try:
            dest, srt, result = cut(film, job, clips, work)
            item.update(result)
            deliver(dest, film["file"], item, job)
            if srt:
                item["captions"] = film["file"].removesuffix(".mp4") + ".srt"
                upload(srt, item["captions"], "text/plain; charset=utf-8", job["passes"])
            item["ok"] = True
        except Failed as e:
            item["error"] = str(e)


def main():
    job = json.loads(os.environ["JOB"])
    if sys.argv[1:2] == ["--local"]:
        folder = Path(sys.argv[2])
        dest, srt, result = cut(job["film"], job, {p.stem: p for p in folder.glob("*.mp4")}, folder / "out")
        print(json.dumps({"film": str(dest), "captions": str(srt), **result}, indent=1))
        return
    work = Path("/work")
    work.mkdir(exist_ok=True)
    report = {"ok": False, "fault": False, "error": "", "takes": [], "film": None}

    def time_up(*_):
        raise TimeoutError("the time limit was reached")
    signal.signal(signal.SIGALRM, time_up)
    signal.alarm(max(60, int(os.environ["LIFE"]) - 120))   # leaves time to report
    try:
        work_through(job, work, report)
        items = report["takes"] + ([{"name": "film", **report["film"]}] if report["film"] else [])
        bad = [f"{t['name']}: {t['error']}" for t in items if not t["ok"]]
        report["ok"], report["error"] = not bad, "; ".join(bad)
    except MachineFault as e:
        report["fault"], report["error"] = True, str(e)
    except Exception as e:  # noqa: BLE001 - whatever happened, report it and end the rental
        report["error"] = f"{type(e).__name__}: {e}"
    signal.alarm(0)
    for item in report["takes"] + ([report["film"]] if report["film"] else []):
        if not item["ok"]:
            item.setdefault("error", report["error"])
    report.update(machine=os.environ.get("CONTAINER_ID"), host=os.environ.get("HOST_ID", ""),
                  seconds=round(time.time() - STARTED))
    # Patient: Hyperdrive may be restarting, and the results are already stored.
    subprocess.run(["curl", "-sS", "-m", "30", "--retry", "40", "--retry-delay", "15", "--retry-all-errors", "-f", "-H",
                    "Content-Type: application/json", "-d", "@-", os.environ["DONE_URL"]],
                   input=json.dumps(report), text=True)


if __name__ == "__main__":
    main()
