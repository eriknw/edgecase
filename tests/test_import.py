"""What `import edgecase` loads: the standard library and the packages of the base install, and
no framework, so that the integrations stay optional extras whose adapters load their
frameworks only when imported.

Each test imports EdgeCase in a fresh interpreter, since this one has loaded the frameworks for
other tests, and reads the names of the top-level modules it loaded.
"""

import json
import re
import subprocess
import sys
from importlib import metadata

import pytest
from packaging.requirements import Requirement

# the frameworks of `edgecase.integrations` and of the apps, and the model SDKs
FRAMEWORKS = [
    "langchain",
    "langchain_core",
    "langchain_neo4j",
    "neo4j",
    "neo4j_graphrag",
    "llama_index",
    "lightrag",
    "mcp",
    "graphrag",
    "openai",
    "anthropic",
    "litellm",
    "shiny",
    "streamlit",
    "panel",
    "solara",
]


def loaded(*modules: str) -> set[str]:
    """The top-level modules that importing `modules` loads in a fresh interpreter, leaving out
    those it had loaded before (such as setuptools' `_distutils_hack`, which a `.pth` file
    loads)."""
    script = (
        "import json, sys\n"
        "before = set(sys.modules)\n"
        + "".join(f"import {module}\n" for module in modules)
        + "print(json.dumps(sorted({name.split('.')[0] for name in set(sys.modules) - before})))"
    )
    run = subprocess.run([sys.executable, "-c", script], capture_output=True, text=True, check=True)
    return set(json.loads(run.stdout))


def normalized(name: str) -> str:
    """A distribution's name as packaging compares them (PEP 503)."""
    return re.sub(r"[-_.]+", "-", name).lower()


def base_install() -> set[str]:
    """The distributions that `pip install edgecase` brings: EdgeCase's dependencies without
    extras, theirs, and so on."""
    found: set[str] = set()
    todo = [("edgecase", frozenset())]
    while todo:
        name, extras = todo.pop()
        try:
            requires = metadata.requires(name) or []
        except metadata.PackageNotFoundError:
            continue
        for text in requires:
            requirement = Requirement(text)
            marker = requirement.marker
            if marker is None or any(
                marker.evaluate({"extra": extra}) for extra in (extras or {""})
            ):
                dist = normalized(requirement.name)
                if dist not in found or requirement.extras:
                    found.add(dist)
                    todo.append((dist, frozenset(requirement.extras)))
    return found


@pytest.mark.parametrize("modules", [["edgecase"], ["edgecase", "edgecase.integrations"]])
def test_no_framework(modules):
    assert loaded(*modules).isdisjoint(FRAMEWORKS)


def test_only_the_base_install():
    try:
        metadata.requires("edgecase")
    except metadata.PackageNotFoundError:
        pytest.skip("EdgeCase isn't installed, so its dependencies aren't known")
    distributions = metadata.packages_distributions()
    # a module of no distribution is the standard library's (or EdgeCase's own, when it's
    # built in place)
    used = {
        normalized(dist)
        for module in loaded("edgecase", "edgecase.integrations")
        for dist in distributions.get(module, [])
    }
    assert used - {"edgecase"} <= base_install()
