import edgecase as ec
import pytest
from great_tables import GT


def two_triangles():
    return ec.Graph.from_edges(
        [("A", "B"), ("B", "C"), ("C", "A"), ("C", "D"), ("D", "E"), ("E", "F"), ("F", "D")]
    )


def data(table: GT):
    """The table's data frame (Great Tables keeps it as `_tbl_data`)."""
    return table._tbl_data


def column(table: GT, name: str) -> dict:
    """A column of the summary, keyed by statistic."""
    df = data(table)
    return dict(zip(df["statistic"], df[name]))


class TestNetworkSummary:
    def test_returns_a_table(self):
        assert isinstance(ec.tbl_network_summary(two_triangles()), GT)

    def test_statistics(self):
        graph = two_triangles()
        values = column(ec.tbl_network_summary(graph), "network")
        assert values["Nodes"] == 6
        assert values["Edges"] == 7
        assert values["Density"] == pytest.approx(graph.density())
        assert values["Mean degree"] == pytest.approx(7 / 3)
        assert values["Clustering"] == pytest.approx(7 / 9)
        assert values["Components"] == 1
        assert values["Highest degree"] == 3
        assert values["Highest betweenness"] == pytest.approx(0.6)
        assert values["Highest PageRank"] == pytest.approx(
            max(graph.pagerank(return_dict=True).values())
        )

    def test_row_groups(self):
        df = data(ec.tbl_network_summary(two_triangles()))
        assert df["group"].unique(maintain_order=True).to_list() == [
            "Size",
            "Structure",
            "Centrality",
        ]

    def test_without_centrality(self):
        df = data(ec.tbl_network_summary(two_triangles(), include_centrality=False))
        assert "Centrality" not in df["group"].to_list()
        assert df.height == 6

    def test_counts_components(self):
        graph = ec.Graph.from_edges([("A", "B"), ("C", "D")]).add_node("E")
        assert column(ec.tbl_network_summary(graph), "network")["Components"] == 3

    def test_by_gives_a_column_per_group(self):
        karate = ec.karate_club()
        table = ec.tbl_network_summary(karate, by="faction")
        assert data(table).columns == ["group", "statistic", "network", "group_0", "group_1"]
        one, two = column(table, "group_0"), column(table, "group_1")
        assert (one["Nodes"], two["Nodes"]) == (16, 18)
        assert (one["Edges"], two["Edges"]) == (33, 35)
        ids = karate.get_node_df().filter(faction=1)["id"].to_list()
        assert one["Clustering"] == pytest.approx(
            karate.subgraph(ids).average_clustering_coefficient()
        )

    def test_by_labels_the_columns_with_the_values(self):
        html = ec.tbl_network_summary(ec.karate_club(), by="faction").as_raw_html()
        assert "faction" in html and "Network" in html

    def test_by_skips_missing_values(self):
        graph = two_triangles()
        graph.set_node_attrs("side", {graph.get_id_from_label(x): "left" for x in "ABC"})
        df = data(ec.tbl_network_summary(graph, by="side"))
        assert df.columns == ["group", "statistic", "network", "group_0"]
        assert column(ec.tbl_network_summary(graph, by="side"), "group_0")["Nodes"] == 3

    def test_by_unknown_attribute(self):
        with pytest.raises(ValueError, match="isn't a node attribute"):
            ec.tbl_network_summary(two_triangles(), by="nope")

    def test_empty_graph(self):
        values = column(ec.tbl_network_summary(ec.Graph()), "network")
        assert values["Nodes"] == 0
        assert values["Highest degree"] is None

    def test_graph_not_modified(self):
        graph = two_triangles()
        columns = graph.get_node_df().columns
        ec.tbl_network_summary(graph)
        assert graph.get_node_df().columns == columns

    def test_formats_counts_as_integers(self):
        html = ec.tbl_network_summary(two_triangles()).as_raw_html()
        assert ">6<" in html and ">0.467<" in html and ">2.33<" in html


class TestCentrality:
    def test_returns_a_table(self):
        assert isinstance(ec.tbl_centrality(two_triangles()), GT)

    def test_default_measures_ranked_by_degree(self):
        df = data(ec.tbl_centrality(two_triangles()))
        assert df.columns == ["node", "degree", "betweenness", "pagerank"]
        assert df["node"].to_list()[:2] == ["C", "D"]
        assert df["degree"].to_list() == sorted(df["degree"].to_list(), reverse=True)

    def test_ranked_by_the_first_measure_ties_by_id(self):
        df = data(ec.tbl_centrality(two_triangles(), measures=["betweenness", "degree"], top=4))
        assert df.columns == ["node", "betweenness", "degree"]
        assert df["node"].to_list() == ["C", "D", "A", "B"]
        assert df["betweenness"].to_list() == pytest.approx([0.6, 0.6, 0.0, 0.0])

    def test_top(self):
        assert data(ec.tbl_centrality(ec.karate_club(), top=5)).height == 5
        assert data(ec.tbl_centrality(ec.karate_club(), top=None)).height == 34
        assert data(ec.tbl_centrality(two_triangles(), top=100)).height == 6

    def test_ranks_every_node_of_a_large_graph(self):
        # `get_node_ids()` returns 1,000 IDs unless told otherwise
        grid = ec.power_grid()
        df = data(ec.tbl_centrality(grid, measures=["degree"], top=None))
        assert df.height == 4941
        assert df["degree"][0] == max(grid.degrees(return_dict=True).values())

    def test_values_match_the_methods(self):
        karate = ec.karate_club()
        df = data(ec.tbl_centrality(karate, top=None))
        pagerank = karate.pagerank(return_dict=True)
        for label, score in zip(df["node"], df["pagerank"]):
            assert score == pytest.approx(pagerank[karate.get_id_from_label(label)])

    def test_metro(self):
        df = data(ec.tbl_centrality(ec.metro(), measures=["betweenness", "degree"], top=5))
        assert df["node"].to_list() == ["Market", "Eastfield", "Riverside", "Central", "Museum"]
        assert df.filter(node="Eastfield")["degree"].item() == 3

    @pytest.mark.parametrize(
        "kwargs, match",
        [
            ({"measures": []}, "measures is empty"),
            ({"measures": ["degree", "closeness"]}, "Unknown measure 'closeness'"),
            ({"top": 0}, "top must be positive"),
        ],
    )
    def test_errors(self, kwargs, match):
        with pytest.raises(ValueError, match=match):
            ec.tbl_centrality(two_triangles(), **kwargs)

    def test_graph_not_modified(self):
        graph = two_triangles()
        columns = graph.get_node_df().columns
        ec.tbl_centrality(graph)
        assert graph.get_node_df().columns == columns
