"""Time each comparison task in EdgeCase, NetworkX and igraph, and check that the answers agree.

EdgeCase is timed twice: as it normally runs, with as many threads as there are cores, and
held to one thread (`RAYON_NUM_THREADS=1`), since NetworkX and igraph use one. The rows go to
results/compare.csv, one per task, with the run's metadata in results/compare.json.

    python scripts/benchmarks/run_compare.py
    python scripts/benchmarks/run_compare.py --only "PageRank; Betweenness (exact)"
"""

from __future__ import annotations

import argparse
import math
import sys
import time

import compare_cases
from harness import Worker, check_load, load_average, metadata, write_results


def _close(a, b, tol) -> bool:
    if a is None or b is None:
        return a is b
    return abs(a - b) <= tol * max(1.0, abs(a), abs(b))


def _scaled(a: dict, b: dict, tol: float) -> bool:
    if a.keys() != b.keys():
        return False
    dot = sum(a[k] * b[k] for k in a)
    norm = sum(b[k] ** 2 for k in b)
    if norm == 0:
        return all(x == 0 for x in a.values())
    s = dot / norm
    top = max((abs(x) for x in a.values()), default=0.0) or 1.0
    return all(abs(a[k] - s * b[k]) <= tol * top for k in a)


def agree(case, a, b) -> bool | None:
    """Whether EdgeCase's answer `a` and another library's `b` agree, by the case's check."""
    check, tol = case.check, case.tol
    if check == "none" or a is None or b is None:
        return None
    if check == "equal":
        return a == b
    if check == "close":
        if isinstance(a, dict):
            if a.keys() != b.keys():
                return False
            top = max((abs(x) for x in a.values() if x is not None), default=0.0) or 1.0
            return all(
                (a[k] is None and b[k] is None)
                or (a[k] is not None and b[k] is not None and abs(a[k] - b[k]) <= tol * top)
                for k in a
            )
        if isinstance(a, list):
            return len(a) == len(b) and all(_close(x, y, tol) for x, y in zip(a, b))
        return _close(a, b, tol)
    if check == "scaled":
        return _scaled(a, b, tol)
    if check == "higher":
        return a["modularity"] >= b["modularity"] - tol
    if check == "lower":
        return a <= b * (1 + tol)
    if check == "valid":
        return a["valid"] and b["valid"]
    if check == "counts":
        return a[0] == b[0] and abs(a[1] - b[1]) <= tol * max(a[1], b[1])
    raise ValueError(f"unknown check {check!r}")


def summary(value) -> str:
    """A short form of a result for the table: a number, or a modularity, or a size."""
    if isinstance(value, bool) or value is None:
        return "" if value is None else str(value)
    if isinstance(value, (int, float)):
        return f"{value:.6g}" if math.isfinite(value) else str(value)
    if isinstance(value, dict) and "modularity" in value:
        return f"Q={value['modularity']:.4f}, {value['groups']} groups"
    if isinstance(value, dict) and "valid" in value:
        return f"{'valid' if value['valid'] else 'INVALID'}, {value['size']}"
    if isinstance(value, tuple) and len(value) == 2:
        return f"{value[0]:,} nodes, {value[1]:,} edges"
    if isinstance(value, (set, list, dict)):
        return f"{len(value):,} items"
    return str(value)[:40]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--only", help="task names, separated by semicolons")
    parser.add_argument("--timeout", type=float, default=300.0, help="seconds per library")
    parser.add_argument("--out", default="compare", help="name of the results files")
    parser.add_argument("--load-limit", type=float, default=4.0)
    parser.add_argument("--force", action="store_true", help="run at any load")
    parser.add_argument(
        "--wait", action="store_true", help="wait for the load to fall, before each task"
    )
    args = parser.parse_args()
    check_load(args.load_limit, args.force, args.wait)

    tasks = [t.strip() for t in args.only.split(";")] if args.only else list(compare_cases.CASES)
    meta = {**metadata(), "timeout": args.timeout}
    rows = []
    start = time.monotonic()
    workers = {
        "edgecase": Worker("compare_cases"),
        "edgecase_1t": Worker("compare_cases", env={"RAYON_NUM_THREADS": "1"}),
        "networkx": Worker("compare_cases"),
        "igraph": Worker("compare_cases"),
    }
    try:
        for i, task in enumerate(tasks, 1):
            if args.wait:
                check_load(args.load_limit, False, wait=True)
            case = compare_cases.CASES[task]
            row = {"task": task, "section": case.section, "dataset": case.data or ""}
            values = {}
            for column, worker in workers.items():
                library = column.removesuffix("_1t")
                if library not in case.run:
                    continue
                reply = worker.run(task, library, timeout=args.timeout)
                row.setdefault("nodes", reply.get("nodes", ""))
                row.setdefault("edges", reply.get("edges", ""))
                row[f"{column}_s"] = reply.get("seconds", "")
                row[f"{column}_status"] = reply["status"]
                if reply["status"] != "ok":
                    row[f"{column}_error"] = reply.get("error", "")
                elif column != "edgecase_1t":
                    values[library] = reply["value"]
                    row[f"{library}_value"] = summary(reply["value"])
            row["check"] = case.check
            for other in ("networkx", "igraph"):
                if "edgecase" in values and other in values:
                    row[f"{other}_agrees"] = agree(case, values["edgecase"], values[other])
            if case.check == "valid" and "edgecase" in values:
                row["edgecase_agrees"] = values["edgecase"]["valid"]
            row["note"] = case.note
            row["load"] = load_average()
            rows.append(row)
            times = "  ".join(
                f"{c} {row[f'{c}_s']:.4f}"
                if isinstance(row.get(f"{c}_s"), float)
                else f"{c} {row.get(f'{c}_status', '-')}"
                for c in workers
            )
            agrees = [row.get(f"{o}_agrees") for o in ("networkx", "igraph")]
            print(
                f"[{i}/{len(tasks)}] {task}: {times}  agree {agrees}", file=sys.stderr, flush=True
            )
    finally:
        for worker in workers.values():
            worker.stop()
    meta["minutes"] = round((time.monotonic() - start) / 60, 1)
    print(write_results(args.out, rows, meta))


if __name__ == "__main__":
    main()
