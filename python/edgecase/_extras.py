"""The install hint of a module whose framework comes with one of EdgeCase's extras."""

from __future__ import annotations

import contextlib
from collections.abc import Iterator


@contextlib.contextmanager
def needs_extra(module: str, extra: str) -> Iterator[None]:
    """Turn a missing framework, in the imports this wraps, into an error that names the extra
    installing it (`edgecase.panel needs panel, ... pip install 'edgecase[panel]'`)."""
    try:
        yield
    except ModuleNotFoundError as err:
        package = (err.name or "").partition(".")[0] or "a framework"
        raise ModuleNotFoundError(
            f"{module} needs {package}, which isn't installed (`pip install 'edgecase[{extra}]'`)",
            name=err.name,
        ) from err
