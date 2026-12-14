from typing import TYPE_CHECKING, Optional

import polars as pl

from edgecase.graph import Graph

# Great Tables is imported when a table is made, as it takes longer to import than EdgeCase
if TYPE_CHECKING:
    from great_tables import GT

# the centrality measures, with their column labels
_MEASURES = {"degree": "Degree", "betweenness": "Betweenness", "pagerank": "PageRank"}

# the rows of the summary: row group, statistic, and decimals (0 for a count)
_SUMMARY_ROWS = [
    ("Size", "Nodes", 0),
    ("Size", "Edges", 0),
    ("Structure", "Density", 3),
    ("Structure", "Mean degree", 2),
    ("Structure", "Clustering", 3),
    ("Structure", "Components", 0),
]
_CENTRALITY_ROWS = [
    ("Centrality", "Highest degree", 0),
    ("Centrality", "Highest betweenness", 3),
    ("Centrality", "Highest PageRank", 3),
]


def _scores(graph: Graph, measure: str) -> dict[int, float]:
    """A centrality measure of every node, keyed by node ID."""
    if measure == "degree":
        return graph.degrees(return_dict=True)
    if measure == "betweenness":
        return graph.betweenness_centrality(return_dict=True)
    return graph.pagerank(return_dict=True)


def _statistics(graph: Graph, include_centrality: bool) -> list[Optional[float]]:
    """The values of the summary's rows, in order."""
    values = [
        graph.count_nodes(),
        graph.count_edges(),
        graph.density(),
        graph.average_degree(),
        graph.average_clustering_coefficient(),
        graph.count_weakly_connected_components(),
    ]
    if include_centrality:
        for measure in _MEASURES:
            scores = _scores(graph, measure)
            values.append(max(scores.values()) if scores else None)
    return values


def _format(table: "GT", rows: list[tuple[str, str, int]]) -> "GT":
    """Format each row with its own number of decimals."""
    for decimals in sorted({decimals for _, _, decimals in rows}):
        indices = [i for i, row in enumerate(rows) if row[2] == decimals]
        if decimals == 0:
            table = table.fmt_integer(rows=indices)
        else:
            table = table.fmt_number(rows=indices, decimals=decimals)
    return table.sub_missing()


def tbl_network_summary(
    graph: Graph,
    by: Optional[str] = None,
    include_centrality: bool = True,
) -> Dict[str, Any]:
    """
    Create a publication-ready summary table of network statistics.

    Parameters
    ----------
    graph
        The input graph to summarize.
    by
        Column to group by (for stratified analysis).
    include_centrality
        Whether to include centrality measures.

    Returns
    -------
    dict
        Summary statistics ready for Great Tables formatting

    Examples
    --------
    ```python
    import edgecase as ec

    G = ec.Graph(directed=False)
    for i in range(10):
        G.add_node(label=str(i))
    for i in range(9):
        G.add_edge(source=str(i), target=str(i+1))

    summary = ec.tbl_network_summary(G)

    # Returns summary dict with n_nodes, n_edges, directed, weighted
    summary
    ```
    """
    stats = {
        "n_nodes": graph.count_nodes(),
        "n_edges": graph.count_edges(),
        "directed": graph.is_directed,
        "weighted": graph.is_weighted,
    }

    # TODO: Add more network statistics
    # - Density
    # - Average degree
    # - Clustering coefficient
    # - Connected components

    return stats


def tbl_centrality(
    graph: Graph,
    measures: Optional[List[str]] = None,
) -> pl.DataFrame:
    """
    Create a table of centrality measures for all nodes.

    Parameters
    ----------
    graph
        The input graph.
    measures
        Centrality measures to compute. Options are: `"betweenness"`, `"pagerank"`, `"degree"`. If
        `None`, computes all available measures.

    Returns
    -------
    pl.DataFrame
        DataFrame with centrality measures for each node.

    Examples
    --------
    ```python
    import edgecase as ec

    G = ec.Graph(directed=False)
    for i in range(10):
        G.add_node(label=str(i))
    for i in range(9):
        G.add_edge(source=str(i), target=str(i+1))

    centrality_df = ec.tbl_centrality(G, measures=['pagerank', 'degree'])

    # Returns DataFrame with centrality measures
    centrality_df
    ```
    """
    if measures is None:
        measures = ["betweenness", "pagerank", "degree"]

    # Placeholder implementation
    return pl.DataFrame(
        {
            "node": [],
            "betweenness": [],
            "pagerank": [],
            "degree": [],
        }
    )
