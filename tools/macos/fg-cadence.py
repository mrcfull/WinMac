#!/usr/bin/env python3
"""When frames really reached the screen, from a log made with WINMAC_PACE_32=1.

    fg-cadence.py <log> [--from SECONDS] [--to SECONDS]

The times are Metal's own (presentedTime), not an average of a counter. --from and --to are a benchmark scene's clock
(its "benchmark scene t=" lines); without them the whole log counts.
"""
import argparse
import collections
import re
import sys

ANSI = re.compile(r"\x1b\[[0-9;]*m")
SHOWN = re.compile(r"pace32 display frame=(\d+) fg=(\d) shown_ns=(\d+)")
READY = re.compile(r"pace32 triple frame=(\d+) made=(\d) ready_ns=(\d+) due_ns=(\d+)")
GPU = re.compile(r"pace32 interp frame=(\d+) projected=(\d) gpu_ns=(\d+)")
SCENE = re.compile(r"benchmark scene .*?\bt=(-?[\d.]+)")
STEP = 1000 / 240  # ms; what the built-in ProMotion display moves its refresh by


def pct(values, p):
    values = sorted(values)
    return values[min(len(values) - 1, int(len(values) * p))]


def analyse(lines, start=None, end=None):
    shown, ready, gpu, dropped, t = [], {}, [], collections.Counter(), None
    for line in lines:
        line = ANSI.sub("", line)
        if m := SCENE.search(line):
            t = float(m[1])
        if start is not None and (t is None or t < start):
            continue
        if end is not None and t is not None and t >= end:
            break
        if m := SHOWN.search(line):
            frame, made, ns = map(int, m.groups())
            if ns:
                shown.append((ns, frame, made))
            else:
                dropped[made] += 1
        elif m := READY.search(line):
            ready[int(m[1])] = (int(m[2]), int(m[3]), int(m[4]))
        elif m := GPU.search(line):
            gpu.append(int(m[3]) / 1e6)
    if len(shown) < 3:
        return None
    shown.sort()
    key = lambda s: (s[1], s[2] or 9)  # within a frame: made 1, made 2, the real one
    gaps = [(b[0] - a[0]) / 1e6 for a, b in zip(shown, shown[1:])]
    frames = collections.defaultdict(set)
    for _, frame, made in shown:
        frames[frame].add(made)
    out = {
        "presents": len(shown), "seconds": (shown[-1][0] - shown[0][0]) / 1e9,
        "mean_fps": 1e9 * (len(shown) - 1) / (shown[-1][0] - shown[0][0]),
        "gap_ms": {"p50": pct(gaps, .5), "p95": pct(gaps, .95), "p99": pct(gaps, .99), "max": max(gaps)},
        "gap_steps": dict(sorted(collections.Counter(round(g / STEP) for g in gaps).items())),
        "out_of_order": sum(key(b) <= key(a) for a, b in zip(shown, shown[1:])),
        "real": sum(0 in f for f in frames.values()),
        "real_with_two_made": sum({0, 1, 2} <= f for f in frames.values()),
        "real_with_one_made": sum(0 in f and len(f) == 2 for f in frames.values()),
        "real_alone": sum(f == {0} for f in frames.values()),
        "never_shown": dict(dropped),
    }
    late = [(ns - ready[f][1]) / 1e6 for ns, f, made in shown if not made and f in ready]
    if late:
        out["real_ready_to_shown_ms"] = {"p50": pct(late, .5), "p95": pct(late, .95), "p99": pct(late, .99)}
    if gpu:
        out["made_gpu_ms_a_frame"] = {"p50": pct(gpu, .5), "p95": pct(gpu, .95), "p99": pct(gpu, .99)}
    return out


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("log")
    p.add_argument("--from", dest="start", type=float)
    p.add_argument("--to", dest="end", type=float)
    a = p.parse_args()
    with open(a.log, errors="replace") as stream:
        out = analyse(stream, a.start, a.end)
    if not out:
        sys.exit("no presents in this log: run with WINMAC_PACE_32=1")
    for k, v in out.items():
        if isinstance(v, dict):
            v = "  ".join(f"{a}: {b:.2f}" if isinstance(b, float) else f"{a}: {b}" for a, b in v.items())
        print(f"{k:24} {v:.2f}" if isinstance(v, float) else f"{k:24} {v}")


if __name__ == "__main__":
    main()
