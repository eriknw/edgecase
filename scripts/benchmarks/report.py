"""Turn the benchmark results into the docs page, the README table and the README chart's data.

Reads results/compare.csv and results/scan.csv (with their .json metadata) and writes:

- user_guide/89-benchmarks.qmd, the full tables: every comparison task, and every method of
  the scan by its API reference section.
- The table between the `benchmarks:start` and `benchmarks:end` markers in README.md.
- assets/readme/benchmarks.json, the headline tasks, which the front page of the docs reads
  and `scripts/readme_graphics.py` draws as the README chart (the chart is redrawn here).

It also prints the cases worth a look when optimizing: methods whose time grows faster than
n^1.3 or that ran out of time, tasks slower than NetworkX or igraph, and answers that differ.

    python scripts/benchmarks/report.py
    python scripts/benchmarks/report.py --compare compare --scan scan
"""

from __future__ import annotations

import argparse
import csv
import json
import math
import statistics
import sys
import textwrap
from pathlib import Path

import yaml
from harness import RESULTS, ROOT

PAGE = ROOT / "user_guide" / "89-benchmarks.qmd"
README = ROOT / "README.md"
CHART_DATA = ROOT / "assets" / "readme" / "benchmarks.json"
START, END = "<!-- benchmarks:start -->", "<!-- benchmarks:end -->"
RAW = "https://raw.githubusercontent.com/rich-iannone/edgecase/main/assets/readme"

# The README's tasks, in its order, by their names in compare_cases.py
HEADLINE = {
    "Build from an edge list": "Build from an edge list",
    "Connected components": "Connected components",
    "PageRank": "PageRank",
    "Distances from one node": "Distances from one node",
    "Triangles per node": "Triangles per node",
    "Average clustering": "Average clustering",
    "k-core decomposition": "k-core decomposition",
    "Louvain communities": "Louvain communities",
    "Betweenness (exact)": "Exact betweenness",
}

# The README's second table, of some of the widest gaps, in its order
HIGHLIGHTS = {
    "Triad census": "Triad census",
    "Harmonic centrality": "Harmonic centrality",
    "Mean distance": "Mean distance",
    "Diameter": "Diameter",
    "Closeness": "Closeness",
    "Edge betweenness": "Edge betweenness",
    "Maximum flow value": "Maximum flow",
    "Spring layout (Fruchterman-Reingold)": "Spring layout",
}

DATASET_NAMES = {
    "condmat": "condmat",
    "power_grid": "power grid",
    "celegans": "C. elegans",
    "football": "football",
    "wiki_vote": "Wikipedia votes",
    "gnutella": "Gnutella",
}

FAMILIES = {
    "sparse": "undirected: a path through every node plus n random edges",
    "directed": "the same, directed, with the path running from node 0 to node n - 1",
    "dag": "a directed acyclic graph: the path plus n random edges from lower to higher nodes",
    "bipartite": "the path plus n random edges between even and odd nodes",
    "tree": "a random tree",
    "weighted": "the sparse graph with edge weights from 1 to 10",
    "empty": "an empty graph, for the generators",
}

CHECKS = {
    "equal": "the same answer",
    "close": "the same numbers, to a tolerance",
    "scaled": "the same values up to one constant factor (the libraries normalize differently)",
    "higher": "communities with a modularity at least as high, to within 0.02",
    "lower": "a total cost no higher",
    "valid": "an answer that is valid (several answers are right)",
    "counts": "the same number of nodes and about the same number of edges",
    "none": "nothing (layouts have no single right answer)",
}


def load(name: str) -> tuple[list[dict], dict]:
    path = RESULTS / f"{name}.csv"
    if not path.exists():
        sys.exit(f"No {path.relative_to(ROOT)}; run the benchmarks first.")
    with path.open() as handle:
        rows = list(csv.DictReader(handle))
    meta = json.loads((RESULTS / f"{name}.json").read_text())
    return rows, meta


def number(value: str) -> float | None:
    try:
        return float(value)
    except (TypeError, ValueError):
        return None


def fmt_time(seconds: float) -> str:
    if seconds >= 10:
        return f"{seconds:,.0f} s"
    if seconds >= 1:
        return f"{seconds:.2f} s"
    ms = seconds * 1000
    if ms >= 100:
        return f"{ms:.0f} ms"
    if ms >= 10:
        return f"{ms:.1f} ms"
    if ms >= 0.01:
        return f"{ms:.2f} ms"
    return "< 0.01 ms"


def fmt_ratio(ratio: float) -> str:
    if ratio >= 10:
        return f"{ratio:,.0f}×"
    return f"{ratio:.1f}×" if ratio >= 1 else f"{ratio:.2g}×"


def fmt_count(value: str) -> str:
    return f"{int(value):,}" if value else ""


def dataset_name(key: str) -> str:
    if not key:
        return "–"
    base = key.removesuffix("_w").removesuffix("_dag").removesuffix("_lcc")
    name = DATASET_NAMES.get(base, base)
    if key.endswith("_w"):
        return f"{name}, weighted"
    if key.endswith("_dag"):
        return f"{name}, as a DAG"
    if key.endswith("_lcc"):
        return f"{name}, largest component"
    return name


def cell(row: dict, column: str, timeout: float) -> str:
    """A library's time for a task, or why it has none."""
    status = row.get(f"{column}_status", "")
    if not status:
        return "–"
    if status == "ok":
        return fmt_time(float(row[f"{column}_s"]))
    if status == "timeout":
        return f"> {fmt_time(timeout)}"
    return status


def speedup(row: dict, other: str, timeout: float) -> str:
    """How many times faster EdgeCase is than `other` on a task."""
    ours = number(row.get("edgecase_s"))
    if ours is None or row.get("edgecase_status") != "ok":
        return "–"
    status = row.get(f"{other}_status", "")
    if status == "ok":
        return fmt_ratio(float(row[f"{other}_s"]) / ours)
    if status == "timeout":
        return f"> {fmt_ratio(timeout / ours)}"
    return "–"


def mark(value: str) -> str:
    return {"True": "✓", "False": "✗"}.get(value, "–")


def table(header: list[str], align: str, rows: list[list[str]]) -> str:
    """A Markdown table with padded columns; `align` has one of l, r or c per column."""
    widths = [max(len(text) for text in column) for column in zip(header, *rows)]
    widths = [max(w, 3) for w in widths]

    def line(cells):
        padded = [
            text.rjust(w) if a == "r" else text.center(w) if a == "c" else text.ljust(w)
            for text, w, a in zip(cells, widths, align)
        ]
        return "| " + " | ".join(padded) + " |"

    rule = {
        "l": lambda w: ":" + "-" * (w - 1),
        "r": lambda w: "-" * (w - 1) + ":",
        "c": lambda w: ":" + "-" * (w - 2) + ":",
    }
    lines = [line(header), "| " + " | ".join(rule[a](w) for a, w in zip(align, widths)) + " |"]
    return "\n".join(lines + [line(row) for row in rows])


def ratios(rows: list[dict], ours: str, other: str) -> list[float]:
    found = []
    for row in rows:
        a, b = number(row.get(f"{ours}_s")), number(row.get(f"{other}_s"))
        if row.get(f"{ours}_status") == "ok" and row.get(f"{other}_status") == "ok" and a and b:
            found.append(b / a)
    return found


def summary_sentence(rows: list[dict], other: str, name: str) -> str:
    multi = ratios(rows, "edgecase", other)
    single = ratios(rows, "edgecase_1t", other)
    if not multi:
        return ""
    faster = sum(r > 1 for r in multi)
    median, median_single = statistics.median(multi), statistics.median(single)
    text = (
        f"Of the {len(multi)} tasks that both EdgeCase and {name} ran, EdgeCase was faster on "
        f"{faster}. Its median speed-up was {fmt_ratio(median)} "
        f"({fmt_ratio(median_single)} on one thread)"
    )
    if median < 1:
        return f"{text}: {name} was typically {fmt_ratio(1 / median)} as fast."
    return f"{text}."


# --- the comparison ---------------------------------------------------------------------


def comparison(rows: list[dict], meta: dict) -> str:
    timeout = float(meta.get("timeout", 300))
    parts = []
    datasets = {}
    for row in rows:
        if row["dataset"] and row["nodes"]:
            datasets.setdefault(row["dataset"], (row["nodes"], row["edges"]))
    parts.append(
        table(
            ["Graph", "Nodes", "Edges"],
            "lrr",
            [
                [dataset_name(key), fmt_count(n), fmt_count(m)]
                for key, (n, m) in sorted(datasets.items(), key=lambda kv: -int(kv[1][0]))
            ],
        )
    )
    parts.append(
        " ".join(
            s
            for s in (
                summary_sentence(rows, "networkx", "NetworkX"),
                summary_sentence(rows, "igraph", "igraph"),
            )
            if s
        )
    )

    by_section = {}
    for row in rows:
        by_section.setdefault(row["section"], []).append(row)
    for section, found in by_section.items():
        parts.append(f"### {section}")
        body = []
        notes = []
        for row in found:
            task = row["task"]
            if row.get("note"):
                notes.append(f"{task}: {row['note']}.")
            check = f"{mark(row.get('networkx_agrees'))} / {mark(row.get('igraph_agrees'))}"
            if row["check"] == "none":
                check = "–"
            body.append(
                [
                    task,
                    dataset_name(row["dataset"]),
                    cell(row, "edgecase", timeout),
                    cell(row, "edgecase_1t", timeout),
                    cell(row, "networkx", timeout),
                    cell(row, "igraph", timeout),
                    speedup(row, "networkx", timeout),
                    speedup(row, "igraph", timeout),
                    check,
                ]
            )
        parts.append(
            table(
                [
                    "Task",
                    "Graph",
                    "EdgeCase",
                    "1 thread",
                    "NetworkX",
                    "igraph",
                    "vs NetworkX",
                    "vs igraph",
                    "Agrees",
                ],
                "llrrrrrrc",
                body,
            )
        )
        if notes:
            parts.append("\n".join(f"- {note}" for note in notes))

    quality = [row for row in rows if row["check"] == "higher"]
    if quality:
        parts.append("### The communities found")
        parts.append(
            "Community detection has no single right answer, so these tasks are checked by the "
            "modularity of the communities each library finds, all scored the same way:"
        )
        parts.append(
            table(
                ["Task", "EdgeCase", "NetworkX", "igraph"],
                "llll",
                [
                    [row["task"]]
                    + [row.get(f"{lib}_value") or "–" for lib in ("edgecase", "networkx", "igraph")]
                    for row in quality
                ],
            )
        )
    return "\n\n".join(parts)


# --- the scan ---------------------------------------------------------------------------


def growth(found: list[dict]) -> float | None:
    """The exponent k in time ~ n^k, from the two largest sizes that took at least 1 ms."""
    timed = [
        (int(r["n"]), float(r["seconds"]))
        for r in found
        if r["status"] == "ok" and float(r["seconds"]) >= 1e-3
    ]
    if len(timed) < 2:
        return None
    (n1, t1), (n2, t2) = timed[-2:]
    return math.log(t2 / t1) / math.log(n2 / n1)


def section_order() -> list[str]:
    config = yaml.safe_load((ROOT / "great-docs.yml").read_text())
    return [section["title"] for section in config["reference"]["sections"]]


def scan(rows: list[dict], meta: dict) -> tuple[str, dict]:
    sizes = [int(n) for n in meta["sizes"]]
    timeout = float(meta.get("timeout", 60))
    methods = {}
    for row in rows:
        methods.setdefault(row["method"], []).append(row)

    skipped = {name: found[0] for name, found in methods.items() if found[0]["status"] == "skip"}
    timed = {name: found for name, found in methods.items() if name not in skipped}
    by_section = {}
    for name, found in timed.items():
        by_section.setdefault(found[0]["section"] or "Other", []).append(name)
    order = [s for s in section_order() if s in by_section]
    order += sorted(s for s in by_section if s not in order)

    parts = []
    growths = {}
    for section in order:
        body = []
        errors = []
        for name in sorted(by_section[section]):
            found = timed[name]
            at = {int(r["n"]): r for r in found}
            cells = []
            for n in sizes:
                r = at.get(n)
                if r is None:
                    cells.append("")
                elif r["status"] == "ok":
                    cells.append(fmt_time(float(r["seconds"])))
                elif r["status"] == "timeout":
                    cells.append(f"> {fmt_time(timeout)}")
                elif r["status"] == "memory":
                    cells.append(f"> {r['error'].removeprefix('over ')}")
                else:
                    cells.append(r["status"])
                    errors.append(f"`{name}()` at {n:,} nodes: {r['error']}")
            k = growth(found)
            growths[name] = k
            body.append(
                [f"`{name}()`", found[0]["family"], *cells, "–" if k is None else f"{k:.1f}"]
            )
        parts.append(f"### {section}")
        parts.append(
            table(
                ["Method", "Graph", *[f"{n:,}" for n in sizes], "Growth"],
                "ll" + "r" * len(sizes) + "r",
                body,
            )
        )
        if errors:
            parts.append("\n".join(f"- {error}" for error in errors))
    if skipped:
        parts.append("### Not timed")
        parts.append(
            "These methods aren't timed: their output or running time grows exponentially with "
            "the graph, their input is fixed, or they draw, print, keep the step log or call a "
            "language model rather than compute:"
        )
        parts.append(
            table(
                ["Method", "Why"],
                "ll",
                [[f"`{name}()`", row["error"]] for name, row in sorted(skipped.items())],
            )
        )
    return "\n\n".join(parts), growths


# --- the page, the README and the chart -------------------------------------------------


def machine(meta: dict) -> str:
    versions = meta["versions"]
    return (
        f"an {meta['machine']} with {meta['cores']} cores, Python {meta['python']}, EdgeCase "
        f"{versions['edgecase']}, NetworkX {versions['networkx']} and python-igraph "
        f"{versions['igraph']}"
    )


def page(compare_rows, compare_meta, scan_rows, scan_meta) -> str:
    scan_text, _ = scan(scan_rows, scan_meta)
    sizes = scan_meta["sizes"]
    sizes = f"{len(sizes)} sizes, from {sizes[0]:,} to {sizes[-1]:,} nodes"
    families = "\n".join(f"- `{key}`: {text}" for key, text in FAMILIES.items())
    checks = "\n".join(f"- {key}: {text}" for key, text in CHECKS.items())
    return reflow(f"""---
title: Benchmarks
guide-section: "Reference"
---

<!-- Generated by scripts/benchmarks/report.py from scripts/benchmarks/results; don't edit. -->

These are timings of EdgeCase on its own and against NetworkX and igraph, measured on
{machine(compare_meta)} ({compare_meta["date"]}). Every time is the fastest of up to five runs,
stopping once a second has been spent, with a fresh copy of the input for each run and the
result returned to Python. Each case runs in its own process, which is stopped if it takes
too long.

## Against NetworkX and igraph

Each library gets the same simple graph, built from one edge list of a bundled dataset (with
self-loops and repeated pairs dropped), and the time is for the task alone, not building the
graph (except in *Build from an edge list*). EdgeCase runs its parallel algorithms on every
core, as it does by default; the *1 thread* column holds it to one
(`RAYON_NUM_THREADS=1`), since NetworkX and igraph use one. *vs NetworkX* and *vs igraph* are
how many times faster EdgeCase is, and *Agrees* is whether its answer matches NetworkX's and
igraph's (✓ / ✓), by a check that depends on the task:

{checks}

{comparison(compare_rows, compare_meta)}

## Every method

Every public method of `Graph` is timed at {sizes}, stopping at the first size that
takes over {scan_meta["stop"]:g} s (or {fmt_time(float(scan_meta["timeout"]))}, the most a
case may take). A method runs on the first of these graphs that it accepts:

{families}

Each graph is simple (with no self-loops, and no pair of nodes joined twice, in either
direction), and all but the tree have about two edges per node. Methods whose output grows with the square of the
graph (a complete graph, a complement) stop at {scan_meta.get("dense_max", 4000):,} nodes.
*Growth* is the exponent $k$ in time $\\propto n^k$ between the two largest sizes that took at
least a millisecond: about 1 for linear time, 2 for quadratic. The arguments of each call are
in `scripts/benchmarks/results/scan.csv`.

{scan_text}
""")


def reflow(text: str) -> str:
    """Wrap the paragraphs of Markdown `text` at 100 characters, leaving everything else."""
    blocks = text.split("\n\n")
    keep = ("|", "- ", "#", "<", "---")
    return "\n\n".join(
        block
        if block.startswith(keep)
        else textwrap.fill(" ".join(block.split()), 100, break_on_hyphens=False)
        for block in blocks
    )


def overall(rows: list[dict]) -> str:
    """How EdgeCase did on every task, in a sentence leading into the README's second table."""
    parts = []
    for other, name in (("networkx", "NetworkX"), ("igraph", "igraph")):
        found = ratios(rows, "edgecase", other)
        faster = sum(r > 1 for r in found)
        count = f"all {len(found)}" if faster == len(found) else f"{faster} of the {len(found)}"
        median = fmt_ratio(statistics.median(found))
        parts.append(f"than {name} on {count} that both finished ({median} at the median)")
    return textwrap.fill(
        f"Across all {len(rows)} tasks compared, EdgeCase was faster {' and faster '.join(parts)}. "
        "Some of the widest gaps, with the speed-up over each library:",
        100,
        break_on_hyphens=False,
    )


def headline(rows: list[dict], meta: dict) -> tuple[str, dict]:
    by_task = {row["task"]: row for row in rows}
    found = [(label, by_task[task]) for task, label in HEADLINE.items() if task in by_task]
    timeout = float(meta.get("timeout", 300))
    body = []
    chart = []
    for label, row in found:
        body.append(
            [
                label,
                cell(row, "edgecase", timeout),
                cell(row, "edgecase_1t", timeout),
                cell(row, "networkx", timeout),
                cell(row, "igraph", timeout),
                speedup(row, "networkx", timeout),
            ]
        )
        chart.append(
            {
                "task": label,
                "graph": f"{row['dataset']} ({fmt_count(row['nodes'])} nodes, "
                f"{fmt_count(row['edges'])} edges)",
                **{
                    lib: float(row[f"{lib}_s"])
                    for lib in ("edgecase", "edgecase_1t", "networkx", "igraph")
                },
            }
        )
    versions = meta["versions"]
    speedups = ", ".join(
        f"{row['task']} {fmt_ratio(row['networkx'] / row['edgecase'])}" for row in chart
    )
    alt = (
        "A bar chart of the speed-up over NetworkX, on a log scale, of EdgeCase and igraph on "
        f"{len(chart)} tasks. EdgeCase's speed-ups: {speedups}."
    )
    picture = (
        '<p align="center">\n  <picture>\n'
        f'    <source media="(prefers-color-scheme: dark)" srcset="{RAW}/benchmarks.dark.svg">\n'
        f'    <img src="{RAW}/benchmarks.light.svg" width="760" alt="{alt}">\n'
        "  </picture>\n</p>"
    )
    highlights = [
        [
            label,
            dataset_name(row["dataset"]),
            cell(row, "edgecase", timeout),
            cell(row, "networkx", timeout),
            cell(row, "igraph", timeout),
            speedup(row, "networkx", timeout),
            speedup(row, "igraph", timeout),
        ]
        for task, label in HIGHLIGHTS.items()
        if (row := by_task.get(task))
    ]
    note = textwrap.fill(
        f"<sub>{meta['machine']}, Python {meta['python']}, NetworkX {versions['networkx']}, "
        f"python-igraph {versions['igraph']}. The 1-thread column holds EdgeCase to one core. "
        "Reproduce with `scripts/benchmarks/run_compare.py` and `report.py`.</sub>",
        100,
        break_on_hyphens=False,
    )
    text = "\n\n".join(
        [
            picture,
            table(
                ["Task", "EdgeCase", "1 thread", "NetworkX", "igraph", "Speed-up over NetworkX"],
                "lrrrrr",
                body,
            ),
            overall(rows),
            table(
                ["Task", "Graph", "EdgeCase", "NetworkX", "igraph", "Over NetworkX", "Over igraph"],
                "llrrrrr",
                highlights,
            ),
            note,
        ]
    )
    data = {
        "meta": {
            "machine": meta["machine"],
            "python": meta["python"],
            "networkx": versions["networkx"],
            "igraph": versions["igraph"],
        },
        "rows": chart,
    }
    return text, data


def replace_between(path: Path, text: str) -> None:
    content = path.read_text()
    if START not in content or END not in content:
        sys.exit(f"{path.name} has no {START} ... {END} markers.")
    before, rest = content.split(START, 1)
    _, after = rest.split(END, 1)
    path.write_text(f"{before}{START}\n\n{text}\n\n{END}{after}")


def leads(compare_rows: list[dict], scan_rows: list[dict], scan_meta: dict) -> str:
    """The cases worth a look when optimizing, as plain text."""
    lines = []
    _, growths = scan(scan_rows, scan_meta)
    steep = sorted(((k, n) for n, k in growths.items() if k is not None and k > 1.3), reverse=True)
    lines.append(f"Methods growing faster than n^1.3 ({len(steep)}):")
    lines += [f"  {k:4.1f}  {name}" for k, name in steep]
    stopped = [r for r in scan_rows if r["status"] not in ("ok", "skip")]
    lines.append(f"Scan cases that didn't finish ({len(stopped)}):")
    lines += [f"  {r['method']} ({r['family']}, n={r['n']}): {r['error']}" for r in stopped]
    for other in ("networkx", "igraph"):
        slower = []
        for row in compare_rows:
            a, b = number(row.get("edgecase_s")), number(row.get(f"{other}_s"))
            if a and b and row.get(f"{other}_status") == "ok" and a > b:
                slower.append((a / b, row["task"]))
        lines.append(f"Tasks slower than {other} ({len(slower)}):")
        lines += [f"  {r:6.1f}x slower  {task}" for r, task in sorted(slower, reverse=True)]
    disagree = [
        (row["task"], other)
        for row in compare_rows
        for other in ("networkx", "igraph")
        if row.get(f"{other}_agrees") == "False"
    ]
    lines.append(f"Answers that don't agree ({len(disagree)}):")
    lines += [f"  {task} (vs {other})" for task, other in disagree]
    return "\n".join(lines)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--compare", default="compare", help="name of the comparison results")
    parser.add_argument("--scan", default="scan", help="name of the scan results")
    parser.add_argument("--no-readme", action="store_true", help="only write the docs page")
    args = parser.parse_args()

    compare_rows, compare_meta = load(args.compare)
    scan_rows, scan_meta = load(args.scan)
    PAGE.write_text(page(compare_rows, compare_meta, scan_rows, scan_meta))
    print(f"Wrote {PAGE.relative_to(ROOT)}")
    if not args.no_readme:
        text, data = headline(compare_rows, compare_meta)
        replace_between(README, text)
        CHART_DATA.write_text(json.dumps(data, indent=2) + "\n")
        sys.path.insert(0, str(ROOT / "scripts"))
        import readme_graphics

        readme_graphics.benchmark_chart()
        print(f"Updated {README.name}, {CHART_DATA.relative_to(ROOT)} and the chart")
    print(leads(compare_rows, scan_rows, scan_meta))


if __name__ == "__main__":
    main()
