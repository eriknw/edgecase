"""Scan every public Graph method on its own, at growing graph sizes.

Each method is first tried at the smallest size on the graph families in turn (an undirected
sparse graph, then directed, a DAG, a bipartite graph, a tree, a weighted graph) until one
works, and then timed on that family at larger and larger sizes while a run takes less than
--stop seconds. The rows go to results/scan.csv, one per method and size, with the run's
metadata in results/scan.json.

    python scripts/benchmarks/run_scan.py                  # the whole scan
    python scripts/benchmarks/run_scan.py --only pagerank,bfs --sizes 1000,4000
    python scripts/benchmarks/run_scan.py --only pagerank --merge   # redo rows in scan.csv
"""

from __future__ import annotations

import argparse
import csv
import json
import sys
import time

import graphs
import scan_cases
from harness import RESULTS, Worker, check_load, load_average, metadata, write_results

SIZES = (250, 1000, 4000, 16000, 64000)


def scan_method(worker: Worker, name: str, args) -> list[dict]:
    base = {"method": name, "section": scan_cases.sections().get(name, "")}
    if name in scan_cases.SKIP:
        return [{**base, "status": "skip", "error": scan_cases.SKIP[name]}]
    families = ("empty",) if scan_cases.is_generator(name) else graphs.FAMILIES
    sizes = args.sizes
    if name in scan_cases.FIXED:
        sizes = sizes[:1]
    elif name in scan_cases.DENSE:
        sizes = [n for n in sizes if n <= args.dense_max]

    # The first family that works at the smallest size
    first = None
    for family in families:
        reply = worker.run(name, family, sizes[0], timeout=args.timeout)
        if first is None:
            first = reply
        if reply["status"] != "error":
            break
    if reply["status"] == "error":
        reply, family = first, families[0]
    rows = [{**base, "family": family, "n": sizes[0], **reply, "load": load_average()}]

    for n in sizes[1:]:
        last = rows[-1]
        if last["status"] != "ok" or last["seconds"] >= args.stop:
            break
        reply = worker.run(name, family, n, timeout=args.timeout)
        rows.append({**base, "family": family, "n": n, **reply, "load": load_average()})
    return rows


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--only", help="comma-separated method names")
    parser.add_argument("--sizes", default=",".join(map(str, SIZES)))
    parser.add_argument("--stop", type=float, default=1.0, help="largest time to grow from")
    parser.add_argument("--timeout", type=float, default=60.0, help="seconds per case")
    parser.add_argument("--dense-max", type=int, default=4000, help="largest n, dense outputs")
    parser.add_argument("--out", default="scan", help="name of the results files")
    parser.add_argument("--load-limit", type=float, default=4.0)
    parser.add_argument("--force", action="store_true", help="run at any load")
    parser.add_argument(
        "--wait", action="store_true", help="wait for the load to fall, before each method"
    )
    parser.add_argument(
        "--merge", action="store_true", help="replace these methods' rows in the --out results"
    )
    args = parser.parse_args()
    args.sizes = [int(n) for n in args.sizes.split(",")]
    check_load(args.load_limit, args.force, args.wait)

    names = args.only.split(",") if args.only else scan_cases.methods()
    meta = {
        **metadata(),
        "sizes": args.sizes,
        "stop": args.stop,
        "timeout": args.timeout,
        "dense_max": args.dense_max,
    }
    rows = []
    start = time.monotonic()
    with Worker("scan_cases") as worker:
        for i, name in enumerate(names, 1):
            if args.wait:
                check_load(args.load_limit, False, wait=True)
            found = scan_method(worker, name, args)
            rows.extend(found)
            last = found[-1]
            shown = f"{last['seconds']:.4f} s" if last.get("status") == "ok" else last["error"]
            print(
                f"[{i}/{len(names)}] {name}: n={last.get('n', '-')} {last['status']} {shown}",
                file=sys.stderr,
                flush=True,
            )
    meta["minutes"] = round((time.monotonic() - start) / 60, 1)
    if args.merge:
        rows, meta = merged(args.out, rows, meta, set(names))
    print(write_results(args.out, rows, meta))


def merged(name: str, rows: list[dict], meta: dict, methods: set[str]) -> tuple[list, dict]:
    """The rows of results/<name> with those of `methods` replaced, in method order."""
    with (RESULTS / f"{name}.csv").open() as handle:
        old = [row for row in csv.DictReader(handle) if row["method"] not in methods]
    rows = sorted(old + rows, key=lambda row: row["method"])
    base = json.loads((RESULTS / f"{name}.json").read_text())
    rerun = {"date": meta["date"], "methods": sorted(methods), "load_start": meta["load_start"]}
    base["reruns"] = [*base.get("reruns", []), rerun]
    base.pop("load_end", None)
    return rows, base


if __name__ == "__main__":
    main()
