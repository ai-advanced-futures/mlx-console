"""The bars are plain text with one blue accent."""

from rich.text import Text

from mlx_console.bars import (
    GIB,
    bar_cells,
    format_gb,
    format_model_memory,
    format_pct,
    render_bar,
    render_mem_bar,
)


def plain(markup: str) -> str:
    return Text.from_markup(markup).plain


def test_the_cell_count_follows_the_fraction():
    assert bar_cells(0.0, 48) == 0
    assert bar_cells(1.0, 48) == 48
    assert bar_cells(0.5, 48) == 24
    assert bar_cells(-1.0, 48) == 0
    assert bar_cells(2.0, 48) == 48


def test_a_simple_bar_is_full_and_empty_cells():
    bar = render_bar(0.25, 48)
    assert len(bar) == 48
    assert bar.count("█") == 12
    assert bar.count("░") == 36


def test_the_memory_bar_has_three_parts_and_a_blue_accent():
    markup = render_mem_bar(
        [30 * GIB, 38 * GIB],
        used_bytes=87 * GIB,
        total_bytes=128 * GIB,
        width=48,
    )
    assert len(plain(markup)) == 48
    assert "[blue]" in markup  # the decision part
    assert "[dim blue]" in markup  # the chat part
    assert plain(markup).count("█") == 32  # 11 decision + 14 chat + 7 rest
    assert plain(markup).count("░") == 16


def test_the_memory_bar_never_grows_past_its_width():
    markup = render_mem_bar(
        [80 * GIB, 80 * GIB],
        used_bytes=200 * GIB,
        total_bytes=128 * GIB,
        width=10,
    )
    assert len(plain(markup)) == 10


def test_no_model_memory_leaves_only_the_rest_of_the_mac():
    markup = render_mem_bar([0, 0], 32 * GIB, 128 * GIB, 48)
    assert plain(markup).count("█") == 12
    assert plain(markup).count("░") == 36


def test_a_third_slot_gets_its_own_part_of_the_bar():
    """The bar follows the registry: a slot that is added needs no change here. [inferred]"""
    markup = render_mem_bar([8 * GIB, 8 * GIB, 8 * GIB], 32 * GIB, 128 * GIB, 48)
    assert len(plain(markup)) == 48
    assert plain(markup).count("█") == 12  # three parts of 3 cells, then the rest


def test_the_values_are_whole_numbers_next_to_the_bars():
    assert format_gb(87 * GIB, 128 * GIB) == "87 / 128 GB"
    assert format_pct(61.7) == "62 %"
    assert format_model_memory(30 * GIB + GIB // 10) == "30.1 GB"
