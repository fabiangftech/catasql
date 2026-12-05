"""Summarizes the pgbench runs of infra/scripts/bench.sh.

Usage: bench_summary.py <dir> <summary.json> <summary.md>

<dir> holds <system>.<workload>.c<clients>.<run>.txt (pgbench output) and
<same name>.logs/ (sampled per-transaction logs). Runs named `warmup` are
ignored. Latency percentiles pool the sampled transactions of all runs of a
configuration; for open-loop runs (-R) latency counts from the scheduled
start, so it includes the time a transaction waited for its turn.
"""
import glob
import json
import os
import re
import statistics
import sys

src, out_json, out_md = sys.argv[1:4]


def number(pattern, text, default=0.0):
    m = re.search(pattern, text, re.M)
    return float(m.group(1)) if m else default


def latencies(logdir, open_loop):
    """Microseconds per sampled transaction; failed ones are skipped."""
    out = []
    for path in glob.glob(os.path.join(logdir, "tx*")):
        with open(path) as f:
            for line in f:
                p = line.split()
                if len(p) < 6 or not p[2].isdigit():
                    continue
                us = int(p[2])
                if open_loop and len(p) >= 7 and p[6].isdigit():
                    us += int(p[6])  # schedule lag
                out.append(us)
    return out


def pct(sorted_us, q):
    if not sorted_us:
        return None
    i = min(len(sorted_us) - 1, int(round(q * (len(sorted_us) - 1))))
    return round(sorted_us[i] / 1000, 3)


groups = {}
for path in sorted(glob.glob(os.path.join(src, "*.txt"))):
    name = os.path.basename(path)[:-4]
    system, workload, clients, run = name.split(".", 3)
    if run == "warmup":
        continue
    mode = "closed"
    rate = None
    if run.startswith("rate"):
        mode = "open"
        rate = int(run[4:].split(".")[0])
    text = open(path).read()
    key = (system, workload, int(clients[1:]), mode, rate)
    g = groups.setdefault(key, {"tps": [], "processed": 0, "failed": 0, "retried": 0, "lat": [], "errors": []})
    if not re.search(r"^tps", text, re.M):
        g["errors"].append(text.strip().splitlines()[-1] if text.strip() else "no output")
        continue
    g["tps"].append(number(r"^tps = ([\d.]+)", text))
    g["processed"] += int(number(r"actually processed: (\d+)", text))
    g["failed"] += int(number(r"number of failed transactions: (\d+)", text))
    g["retried"] += int(number(r"number of transactions retried: (\d+)", text))
    g["lat"] += latencies(path[:-4] + ".logs", mode == "open")

rows = []
for (system, workload, clients, mode, rate), g in sorted(groups.items()):
    lat = sorted(g["lat"])
    attempted = g["processed"] + g["failed"]
    rows.append({
        "system": system, "workload": workload, "clients": clients, "mode": mode, "rate": rate,
        "runs": len(g["tps"]),
        "tps_median": round(statistics.median(g["tps"]), 1) if g["tps"] else None,
        "tps_min": round(min(g["tps"]), 1) if g["tps"] else None,
        "tps_max": round(max(g["tps"]), 1) if g["tps"] else None,
        "latency_ms": {"p50": pct(lat, .5), "p95": pct(lat, .95), "p99": pct(lat, .99),
                       "p99.9": pct(lat, .999), "max": pct(lat, 1.0), "samples": len(lat)},
        "failed": g["failed"],
        "retried_pct": round(100 * g["retried"] / attempted, 2) if attempted else None,
        "errors": g["errors"],
    })

with open(out_json, "w") as f:
    json.dump(rows, f, indent=2)

with open(out_md, "w") as f:
    f.write("| System | Workload | Clients | Load | TPS median (min–max) | p50 | p95 | p99 | p99.9 | max | Retried | Failed |\n")
    f.write("|---|---|---|---|---|---|---|---|---|---|---|---|\n")
    for r in rows:
        l = r["latency_ms"]
        load = "closed" if r["mode"] == "closed" else f"{r['rate']} tx/s"
        tps = "error: " + "; ".join(r["errors"])[:80] if r["tps_median"] is None else \
            f"{r['tps_median']:,.0f} ({r['tps_min']:,.0f}–{r['tps_max']:,.0f})"
        f.write(f"| {r['system']} | {r['workload']} | {r['clients']} | {load} | {tps} | "
                f"{l['p50']} | {l['p95']} | {l['p99']} | {l['p99.9']} | {l['max']} | "
                f"{r['retried_pct']}% | {r['failed']} |\n")
