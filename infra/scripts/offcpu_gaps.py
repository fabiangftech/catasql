#!/usr/bin/env python3
"""Where one thread sleeps, from `perf script` of sched:sched_switch events.

Input: `perf record -e sched:sched_switch -g -t <tid>` output, through
`perf script`. Each event is the thread being switched out, with its stack.
The time until its next switch-out is attributed to that stack: it is
mostly time off the CPU (the thread runs for microseconds per commit
group), so long gaps show what blocked it and for how long.

Usage: perf script -i seq.data | offcpu_gaps.py <window seconds>
"""
import collections
import re
import sys

HEADER = re.compile(r"^\S.*?\s(\d+\.\d+):\s+sched:sched_switch:.*?prev_state=(\S+)")
FRAME = re.compile(r"^\s+[0-9a-f]+\s+(.*?)(\+0x[0-9a-f]+)?\s+\((.*)\)$")
# Frames that say nothing about why the thread stopped.
NOISE = re.compile(
    r"^(__schedule|schedule|__x64_sys|do_syscall|entry_SYSCALL|syscall|__GI_|__futex|futex_|"
    r"do_futex|__libc|_raw_spin|preempt_schedule|\[unknown\])"
)


def frames(lines):
    out = []
    for line in lines:
        m = FRAME.match(line)
        if not m:
            continue
        sym = m.group(1)
        if NOISE.match(sym) or sym.startswith("0x"):
            continue
        out.append(re.sub(r"::h[0-9a-f]{16}$", "", sym))
    return out


def main():
    window = float(sys.argv[1]) if len(sys.argv) > 1 else 0.0
    events = []  # (time, state, frames)
    cur = None
    for line in sys.stdin:
        line = line.rstrip("\n")
        m = HEADER.match(line)
        if m:
            cur = [float(m.group(1)), m.group(2), []]
            events.append(cur)
        elif cur is not None and line.strip():
            cur[2].append(line)
    if len(events) < 2:
        print("no sched_switch events recorded")
        return

    buckets = [(0.001, "<1 ms"), (0.010, "1-10 ms"), (0.050, "10-50 ms"), (0.100, "50-100 ms"),
               (0.200, "100-200 ms"), (float("inf"), ">=200 ms")]
    hist = collections.Counter()
    by_stack = collections.defaultdict(lambda: [0, 0.0, 0.0])  # count, total, max
    long_stack = collections.defaultdict(lambda: [0, 0.0, 0.0])
    for (t, state, lines), (t2, _, _) in zip(events, events[1:]):
        gap = t2 - t
        for limit, label in buckets:
            if gap < limit:
                hist[label] += 1
                break
        key = f"[{state}] " + " <- ".join(frames(lines)[:8])
        for table in [by_stack] + ([long_stack] if gap >= 0.010 else []):
            s = table[key]
            s[0] += 1
            s[1] += gap
            s[2] = max(s[2], gap)

    span = events[-1][0] - events[0][0]
    print(f"sequencer switch-outs: {len(events)} in {span:.1f} s (window {window:.0f} s)")
    print("gap until next switch-out:")
    for _, label in buckets:
        print(f"  {label:>11}: {hist[label]}")
    for title, table in (("gaps >= 10 ms, by stack", long_stack), ("all gaps, by total time", by_stack)):
        print(f"\n{title} (count, total s, max ms):")
        top = sorted(table.items(), key=lambda kv: -kv[1][1])[:12]
        for key, (n, total, mx) in top:
            print(f"  {n:7d} {total:8.3f} {mx * 1000:8.1f}  {key}")


if __name__ == "__main__":
    main()
