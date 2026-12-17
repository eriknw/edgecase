"""Shared machinery for the benchmarks: timing, a worker process with a time limit, and metadata.

Every case runs in a separate worker process so that one which hangs, runs out of memory, or
aborts the interpreter costs only that case: the worker is killed or found dead, the case is
recorded as a timeout or a crash, and a fresh worker takes the next one.
"""

from __future__ import annotations

import csv
import gc
import importlib
import json
import multiprocessing as mp
import os
import platform
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
RESULTS = HERE / "results"


def best_of(run, setup=None, repeat: int = 5, budget: float = 1.0):
    """Time `run(setup())` up to `repeat` times, stopping early once `budget` seconds are spent.

    `setup` builds a fresh input for each repeat, outside the timed region, so that methods
    which change the graph are timed on the same input every time. Returns the fastest time,
    the number of repeats, and the result of the last run.
    """
    times = []
    result = None
    while True:
        arg = setup() if setup is not None else None
        gc.collect()
        start = time.perf_counter()
        result = run(arg)
        times.append(time.perf_counter() - start)
        if len(times) >= repeat or sum(times) >= budget:
            return min(times), len(times), result


def _serve(conn, path: str, module_name: str, env: dict) -> None:
    os.environ.update(env)
    sys.path.insert(0, path)
    module = importlib.import_module(module_name)
    while True:
        try:
            message = conn.recv()
        except EOFError:
            return
        if message is None:
            return
        try:
            reply = module.run_case(*message)
        except BaseException as error:  # noqa: BLE001 - every failure is a result here
            reply = {"status": "error", "error": f"{type(error).__name__}: {error}"[:300]}
        conn.send(reply)


class Worker:
    """A spawned process that runs `module.run_case(*message)` with a time limit.

    `env` is set in the worker's environment before the module is imported, as with
    `RAYON_NUM_THREADS=1` to keep EdgeCase to one thread.
    """

    def __init__(self, module_name: str, env: dict | None = None):
        self.module_name = module_name
        self.env = env or {}
        self.context = mp.get_context("spawn")
        self.process = None
        self.conn = None

    def _start(self) -> None:
        self.conn, child = self.context.Pipe()
        self.process = self.context.Process(
            target=_serve, args=(child, str(HERE), self.module_name, self.env), daemon=True
        )
        self.process.start()
        child.close()

    def stop(self) -> None:
        if self.process is not None:
            if self.process.is_alive():
                self.process.kill()
            self.process.join()
        self.process = None
        self.conn = None

    def run(self, *message, timeout: float, max_gb: float = 8.0) -> dict:
        """Run one case, killing the worker if it takes over `timeout` s or `max_gb` GB."""
        if self.process is None or not self.process.is_alive():
            self._start()
        self.conn.send(message)
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.conn.poll(1.0):
                try:
                    return self.conn.recv()
                except EOFError:
                    code = self.process.exitcode
                    self.stop()
                    return {"status": "crash", "error": f"worker exited with code {code}"}
            if resident_gb(self.process.pid) > max_gb:
                self.stop()
                return {"status": "memory", "error": f"over {max_gb:g} GB"}
        self.stop()
        return {"status": "timeout", "error": f"over {timeout:g} s"}

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.stop()


def resident_gb(pid: int) -> float:
    """The resident memory of a process in GB (0 if `ps` can't tell)."""
    out = subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True)
    try:
        return int(out.stdout.strip()) / 1024**2
    except ValueError:
        return 0.0


def load_average() -> float:
    return round(os.getloadavg()[0], 2)


def check_load(limit: float, force: bool, wait: bool = False) -> None:
    """Exit if the machine is busier than `limit`, unless `force`; with `wait`, wait for it."""
    load = load_average()
    if force or load <= limit:
        return
    if not wait:
        sys.exit(f"The 1-minute load average is {load} (limit {limit}); pass --force to run.")
    print(f"Waiting for the load average ({load}) to fall to {limit}", file=sys.stderr, flush=True)
    while load_average() > limit:
        time.sleep(60)


def _git(*args: str) -> str:
    try:
        out = subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True)
    except OSError:
        return ""
    return out.stdout.strip()


def metadata() -> dict:
    import edgecase

    try:
        cpu = subprocess.run(
            ["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True
        ).stdout.strip()
    except OSError:
        cpu = ""
    versions = {"edgecase": edgecase.__version__}
    for name in ("networkx", "igraph"):
        try:
            versions[name] = importlib.import_module(name).__version__
        except ImportError:
            versions[name] = None
    return {
        "date": time.strftime("%Y-%m-%d"),
        "machine": cpu or platform.processor() or platform.machine(),
        "cores": os.cpu_count(),
        "platform": platform.platform(),
        "python": platform.python_version(),
        "versions": versions,
        "commit": _git("rev-parse", "--short", "HEAD"),
        "dirty": bool(_git("status", "--porcelain", "--untracked-files=no")),
        "load_start": load_average(),
    }


def write_results(name: str, rows: list[dict], meta: dict) -> Path:
    """Write `rows` to results/<name>.csv and `meta` to results/<name>.json."""
    RESULTS.mkdir(exist_ok=True)
    path = RESULTS / f"{name}.csv"
    fields = list(dict.fromkeys(key for row in rows for key in row))
    with path.open("w", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=fields)
        writer.writeheader()
        writer.writerows(rows)
    meta = {**meta, "load_end": load_average()}
    (RESULTS / f"{name}.json").write_text(json.dumps(meta, indent=2) + "\n")
    return path
