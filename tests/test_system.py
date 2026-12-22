"""The macmon reader turns one JSON line into system numbers."""

import json
import sys
from pathlib import Path

import pytest

from mlx_console.system import SystemStats, parse_macmon_line, stream_stats

SAMPLE = (Path(__file__).parent / "fixtures/macmon-sample.json").read_text()


def test_one_real_macmon_line_gives_the_numbers_for_the_bars():
    stats = parse_macmon_line(SAMPLE)
    assert stats.mem_total_bytes == 137438953472
    assert stats.mem_used_bytes == 112467394560
    assert round(stats.gpu_pct, 1) == 7.9
    assert round(stats.cpu_pct, 1) == 43.4
    assert stats.temp_c == 43  # the higher of 32.96 (cpu) and 43.08 (gpu), rounded


def test_the_cpu_value_falls_back_to_the_higher_core_group():
    line = json.loads(SAMPLE)
    del line["cpu_usage_pct"]
    stats = parse_macmon_line(json.dumps(line))
    assert round(stats.cpu_pct, 1) == 43.4


def test_a_broken_line_is_an_error():
    with pytest.raises(ValueError):
        parse_macmon_line("not json")


def test_the_stream_yields_one_stats_object_for_each_line():
    script = "import sys; sys.stdout.write(open(%r).read())" % str(
        Path(__file__).parent / "fixtures/macmon-sample.json"
    )
    seen = list(stream_stats(command=[sys.executable, "-c", script]))
    assert len(seen) == 1
    assert isinstance(seen[0], SystemStats)
    assert seen[0].temp_c == 43
