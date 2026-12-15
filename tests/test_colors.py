import edgecase as ec
import polars as pl
import pytest
from edgecase.colors import COLOR_PALETTES, PALETTE_CATEGORIES

CATEGORIES = ["sequential", "diverging", "qualitative", "viridis"]


class TestListPalettes:
    def test_all_sorted(self):
        names = ec.list_palettes()
        assert names == sorted(COLOR_PALETTES)
        assert len(names) == 45
        # Python sorts the capitalized ColorBrewer names first
        assert names[0] == "Accent" and names[-1] == "viridis"

    def test_categories(self):
        assert list(PALETTE_CATEGORIES) == CATEGORIES
        sizes = {category: len(ec.list_palettes(category)) for category in CATEGORIES}
        assert sizes == {"sequential": 18, "diverging": 9, "qualitative": 13, "viridis": 5}

    def test_each_palette_in_one_category(self):
        listed = [name for category in CATEGORIES for name in ec.list_palettes(category)]
        assert sorted(listed) == ec.list_palettes()

    def test_qualitative_holds_the_defaults(self):
        qualitative = ec.list_palettes("qualitative")
        for name in ["tableau", "default", "vibrant", "pastel", "dark", "Set2", "Paired"]:
            assert name in qualitative

    def test_palette_sizes(self):
        # as the docstring's figure describes them
        for name in ec.list_palettes("sequential") + ec.list_palettes("diverging"):
            assert len(ec.get_palette(name)) == 9
        for name in ec.list_palettes("viridis"):
            assert len(ec.get_palette(name)) == 10
        sizes = {name: len(ec.get_palette(name)) for name in ec.list_palettes("qualitative")}
        assert sorted(name for name, n in sizes.items() if n == 8) == [
            "Accent",
            "Dark2",
            "Pastel2",
            "Set2",
        ]
        assert sorted(name for name, n in sizes.items() if n == 9) == ["Pastel1", "Set1"]
        assert sorted(name for name, n in sizes.items() if n == 10) == [
            "dark",
            "default",
            "pastel",
            "tableau",
            "vibrant",
        ]
        assert sorted(name for name, n in sizes.items() if n == 12) == ["Paired", "Set3"]

    def test_the_football_example(self):
        football = ec.football()
        groups = football.get_node_df()["conference"].n_unique()
        assert (football.count_nodes(), groups) == (115, 12)
        assert (football.get_node_df()["conference"] == "Independents").sum() == 5
        enough = [
            name for name in ec.list_palettes("qualitative") if len(ec.get_palette(name)) >= groups
        ]
        assert enough == ["Paired", "Set3"]

    @pytest.mark.parametrize("category", ["legacy", "Sequential", ""])
    def test_unknown_category(self, category):
        with pytest.raises(ValueError, match="Unknown category"):
            ec.list_palettes(category)


class TestGetPalette:
    def test_exported(self):
        from edgecase import colors

        assert ec.get_palette is colors.get_palette
        assert {"get_palette", "list_palettes"} <= set(ec.__all__)

    def test_set2(self):
        colors = ec.get_palette("Set2")
        assert colors == COLOR_PALETTES["Set2"]
        assert len(colors) == 8 and colors[:2] == ["#66c2a5", "#fc8d62"]

    def test_returns_a_copy(self):
        ec.get_palette("Blues").reverse()
        ec.get_palette("Blues").append("#000000")
        assert ec.get_palette("Blues")[0] == "#f7fbff"
        assert len(ec.get_palette("Blues")) == 9

    def test_unknown_name(self):
        with pytest.raises(ValueError, match="Unknown palette 'set2'"):
            ec.get_palette("set2")

    def test_the_faction_colors(self):
        # plot() gives the palette's colors to the factions in sorted order
        karate = ec.karate_club()
        factions = karate.get_node_df()["faction"].unique().sort().to_list()
        assert dict(zip(factions, ec.get_palette("Set2"))) == {1: "#66c2a5", 2: "#fc8d62"}
        roles = dict(
            karate.get_node_df()
            .select("faction", "role")
            .filter(pl.col("role") != "Member")
            .iter_rows()
        )
        assert roles == {1: "Instructor", 2: "Administrator"}
        html = karate.plot(color_by="faction", palette="Set2", seed=1)._repr_html_()
        assert "#66c2a5" in html and "#fc8d62" in html and "#8da0cb" not in html

    def test_the_coreness_colors(self):
        karate = ec.karate_club()
        karate.coreness()
        blues = ec.get_palette("Blues")[2::2]
        assert blues == ["#c6dbef", "#6baed6", "#2171b5", "#08306b"]
        karate.colorize_node_attrs("coreness", palette=blues)
        pairs = karate.get_node_df().group_by("coreness", "color").len().sort("coreness")
        assert pairs["color"].to_list() == blues
        assert pairs["len"].to_list() == [1, 11, 12, 10]
