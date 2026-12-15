import edgecase as ec
import pytest
from edgecase.colors import COLOR_PALETTES, PALETTE_CATEGORIES, get_palette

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
            assert len(get_palette(name)) == 9
        for name in ec.list_palettes("viridis"):
            assert len(get_palette(name)) == 10
        sizes = {name: len(get_palette(name)) for name in ec.list_palettes("qualitative")}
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
            name for name in ec.list_palettes("qualitative") if len(get_palette(name)) >= groups
        ]
        assert enough == ["Paired", "Set3"]

    @pytest.mark.parametrize("category", ["legacy", "Sequential", ""])
    def test_unknown_category(self, category):
        with pytest.raises(ValueError, match="Unknown category"):
            ec.list_palettes(category)
