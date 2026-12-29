#!/usr/bin/env python3
"""Find flicker in a finished film: places that change and change back within a few pictures.

    scripts/check_film.py FILM [--sheets DIR] [--json FILE] [--from S] [--to S]
                               [--within PICTURES] [--level GREY] [--jobs N]

Prints one line for each event, strongest first: time, place in the picture, strength (grey levels out of 255) and
how many pictures it lasted. `--sheets` writes a strip of the pictures round each event. Exits 1 when it finds
something, 0 when the take is steady.

How: a place counts when it differs from the picture before by the same sign as from a picture up to `--within`
later, after the motion of that part of the picture is taken out. A camera cut changes and does not change back, so
it is not an event. Flames, spinning wheels and glitter do change back: look at the strongest hits, not at the count.
Needs ffmpeg, ffprobe, numpy and Pillow.
"""
import argparse
import json
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import numpy as np

WIDTH, HEIGHT = 960, 540  # the size the film is searched at
FINE, REACH = 4, 2  # size of a spot, and how many spots away its like may be in the next picture
CELL = 12  # side of the smallest place looked at, 1/80 of the width
TILE_H, TILE_W = 108, 120  # the parts whose motion is measured separately
CHUNK_S = 10.0


def probe(film):
    out = subprocess.run(
        ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
         "stream=width,height,avg_frame_rate:format=duration", "-of", "json", str(film)],
        capture_output=True, text=True)
    if out.returncode:
        sys.exit(f"check_film: cannot read {film}: {out.stderr.strip()}")
    info = json.loads(out.stdout)
    if not info.get("streams"):
        sys.exit(f"check_film: {film} has no picture")
    stream = info["streams"][0]
    top, bottom = map(int, stream["avg_frame_rate"].split("/"))
    return stream["width"], stream["height"], top / bottom, float(info["format"]["duration"])


def pictures(film, start, count):
    """`count` grey pictures from `start` seconds, at the search size; bars keep the film's shape."""
    fit = (f"scale={WIDTH}:{HEIGHT}:force_original_aspect_ratio=decrease:flags=area,"
           f"pad={WIDTH}:{HEIGHT}:(ow-iw)/2:(oh-ih)/2,format=gray")
    raw = subprocess.run(
        ["ffmpeg", "-v", "error", "-threads", "2", "-ss", f"{max(start, 0):.6f}", "-i", str(film),
         "-frames:v", str(count), "-vf", fit, "-f", "rawvideo", "-"], capture_output=True)
    if raw.returncode:
        raise RuntimeError(f"ffmpeg at {start:.1f} s: {raw.stderr.decode().strip()}")
    return np.frombuffer(raw.stdout, np.uint8).reshape(-1, HEIGHT, WIDTH).astype(np.float32)


def cells(picture, size=CELL):
    h, w = picture.shape
    return picture.reshape(h // size, size, w // size, size).mean((1, 3))


def returned(before, after):
    """How far a place went and came back: the smaller of the two changes, where both have one sign."""
    return np.where(before * after > 0, np.minimum(abs(before), abs(after)), 0)


def motion(a, b, window):
    """Whole-pixel shift that lays `b` over `a`, by phase correlation."""
    spectrum = np.fft.rfft2((a - a.mean()) * window) * np.conj(np.fft.rfft2((b - b.mean()) * window))
    peak = np.fft.irfft2(spectrum / (abs(spectrum) + 1e-3), s=a.shape)
    at = np.unravel_index(peak.argmax(), peak.shape)
    return tuple((int(v) + n // 2) % n - n // 2 for v, n in zip(at, a.shape))


WINDOW = np.outer(np.hanning(TILE_H), np.hanning(TILE_W))


def without_motion(frames, i, j, tile):
    """What of picture `i` cannot come from picture `j` by moving: near and far ground shift by different amounts, so
    each spot is held against the darkest and the brightest of the spots round it, not against one."""
    now, other = frames[i][tile], frames[j][tile]
    moved = cells(np.roll(other, motion(now, other, WINDOW), (0, 1)), FINE)
    now = cells(now, FINE)
    n = 2 * REACH + 1
    round_it = np.lib.stride_tricks.sliding_window_view(moved, (n, n))
    edge = CELL // FINE
    inner = now[edge:-edge, edge:-edge]
    low, high = (f(round_it, axis=(2, 3))[edge - REACH:edge - REACH + inner.shape[0],
                                          edge - REACH:edge - REACH + inner.shape[1]] for f in (np.min, np.max))
    return cells(inner - np.clip(inner, low, high), edge)


def is_cut(before, after, beyond):
    """The picture changes as a whole between `before` and `after`, and stays changed."""
    step, stay, gone = (float(abs(a - b).mean()) for a, b in ((after, before), (beyond, after), (beyond, before)))
    return step > 4 * stay + 2 and gone > 0.5 * step


def search(frames, first, wanted, within, level):
    """Hits (picture, lasted, strength, x, y) for the `wanted` pictures of `frames`; picture 0 of them is `first`."""
    small = [cells(f) for f in frames]
    hits = []
    for i in wanted:
        best = {}
        for lasted in range(1, within + 1):
            j = i + lasted
            if i < 1 or j >= len(frames):
                break
            last = i + lasted - 1
            if is_cut(small[i - 1], small[i], small[i + 1]) or is_cut(small[j], small[last], small[last - 1]):
                continue
            rough = returned(small[i] - small[i - 1], small[last] - small[j])
            tiles = {(int(y) * CELL // TILE_H, int(x) * CELL // TILE_W) for y, x in np.argwhere(rough > 0.8 * level)}
            for ty, tx in tiles:
                y0, x0 = ty * TILE_H, tx * TILE_W
                tile = np.s_[y0:y0 + TILE_H, x0:x0 + TILE_W]
                left = returned(without_motion(frames, i, i - 1, tile),
                                without_motion(frames, last, j, tile))
                strength = float(left.max())
                if strength > level and strength > best.get((ty, tx), (0,))[0]:
                    cy, cx = np.unravel_index(left.argmax(), left.shape)
                    best[ty, tx] = strength, lasted, x0 + CELL * (int(cx) + 1.5), y0 + CELL * (int(cy) + 1.5)
        hits += [(first + i, lasted, strength, x, y) for strength, lasted, x, y in best.values()]
    return hits


def events(hits, rate):
    """Join the hits of one moment (within a fifth of a second and an eighth of the width)."""
    out = []
    for picture, lasted, strength, x, y in sorted(hits, key=lambda h: -h[2]):
        for e in out:
            if abs(e["picture"] - picture) <= rate / 5 and np.hypot(e["x"] - x, e["y"] - y) < WIDTH / 8:
                e["hits"] += 1
                break
        else:
            out.append({"picture": picture, "lasted": lasted, "strength": strength, "x": x, "y": y, "hits": 1})
    return out


def sheet(film, event, size, rate, path):
    """Five pictures round the event: the place itself above, the whole picture below."""
    from PIL import Image, ImageDraw
    w, h = size
    start = max(event["picture"] - 2, 0)
    raw = subprocess.run(["ffmpeg", "-v", "error", "-ss", f"{max((start - 0.5) / rate, 0):.6f}", "-i", str(film),
                          "-frames:v", "5", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"], capture_output=True).stdout
    frames = np.frombuffer(raw, np.uint8).reshape(-1, h, w, 3)
    side = min(w, h) // 4
    x = int(np.clip(event["at"][0] - side / 2, 0, w - side))
    y = int(np.clip(event["at"][1] - side / 2, 0, h - side))
    out = Image.new("RGB", (5 * 384, 384 + 216))
    for k, frame in enumerate(frames):
        whole = Image.fromarray(frame)
        out.paste(whole.crop((x, y, x + side, y + side)).resize((380, 380)), (k * 384, 0))
        ImageDraw.Draw(whole).rectangle((x, y, x + side, y + side), outline=(255, 90, 0), width=max(2, w // 300))
        whole.thumbnail((380, 216))
        out.paste(whole, (k * 384, 384))
    out.save(path)


def check(film, start=0.0, end=None, within=1, level=2.5, jobs=4):
    width, height, rate, duration = probe(film)
    first, last = round(start * rate), round(min(end or duration, duration) * rate)
    step = round(CHUNK_S * rate)

    def part(begin):
        count = min(step, last - begin)
        lead = min(begin, 1)
        # Half a picture early, so that rounding never starts one late.
        frames = pictures(film, (begin - lead - 0.5) / rate, lead + count + within)
        return search(frames, begin - lead, range(lead, lead + count), within, level)

    with ThreadPoolExecutor(jobs) as pool:
        hits = [h for found in pool.map(part, range(first, last, step)) for h in found]
    scale = max(width / WIDTH, height / HEIGHT)
    found = events(hits, rate)
    for e in found:
        x, y = e.pop("x"), e.pop("y")
        e["seconds"] = round(e["picture"] / rate, 3)
        e["at"] = [round((x - WIDTH / 2) * scale + width / 2), round((y - HEIGHT / 2) * scale + height / 2)]
        e["strength"] = round(e["strength"], 1)
    return found, (width, height), rate


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    p.add_argument("film", type=Path)
    p.add_argument("--sheets", type=Path, metavar="DIR", help="write pictures of the strongest events here")
    p.add_argument("--most", type=int, default=20, help="events to list and draw (default 20)")
    p.add_argument("--json", type=Path, metavar="FILE", help="write all events here")
    p.add_argument("--from", dest="start", type=float, default=0.0, metavar="S")
    p.add_argument("--to", dest="end", type=float, metavar="S")
    p.add_argument("--within", type=int, default=1, metavar="PICTURES", help="longest blink (default 1)")
    p.add_argument("--level", type=float, default=2.5, metavar="GREY", help="weakest blink, of 255 (default 2.5)")
    p.add_argument("--jobs", type=int, default=4)
    a = p.parse_args()
    if a.within < 1 or a.level <= 0 or a.jobs < 1:
        p.error("--within, --level and --jobs must be positive")
    found, size, rate = check(a.film, a.start, a.end, a.within, a.level, a.jobs)
    if a.json:
        a.json.write_text(json.dumps(found, indent=1) + "\n")
    if a.sheets:
        a.sheets.mkdir(parents=True, exist_ok=True)
    for e in found[:a.most]:
        line = (f"{e['seconds']:8.2f} s  at {e['at'][0]},{e['at'][1]}  strength {e['strength']:.1f}  "
                f"{e['lasted']} picture{'s' if e['lasted'] > 1 else ''}")
        if a.sheets:
            path = a.sheets / f"{e['seconds']:08.2f}s_{e['at'][0]}_{e['at'][1]}.png"
            sheet(a.film, e, size, rate, path)
            line += f"  {path}"
        print(line)
    print(f"{len(found)} event{'' if len(found) == 1 else 's'} in {a.film}")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
