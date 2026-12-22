"""The memory module reads the physical footprint with vmmap."""

import os
import sys

import pytest

from mlx_console.memory import footprint_bytes, group_footprint_bytes, group_pids, parse_footprint

VMMAP_TAIL = """
ReadOnly portion of Libraries: Total=574.6M resident=0K(0%)
Writable regions: Total=1.1G written=0K(0%)

Physical footprint:         7056K
Physical footprint (peak):  7056K
"""


def test_the_footprint_line_is_read_in_bytes():
    assert parse_footprint(VMMAP_TAIL) == 7056 * 1024


def test_megabytes_and_gigabytes_are_read():
    assert parse_footprint("Physical footprint:         1.5M\n") == int(1.5 * 1024**2)
    assert parse_footprint("Physical footprint:         38.2G\n") == int(38.2 * 1024**3)


def test_a_text_without_the_line_is_an_error():
    with pytest.raises(ValueError):
        parse_footprint("nothing here\n")


def test_a_real_child_group_reports_more_than_one_megabyte(wait_for, spawn):
    child = spawn([sys.executable, "-c", "import time; time.sleep(30)"])
    pgid = os.getpgid(child.pid)
    assert wait_for(lambda: child.pid in group_pids(pgid))
    assert footprint_bytes(child.pid) > 1024 * 1024
    assert group_footprint_bytes(pgid) >= footprint_bytes(child.pid)


def test_a_gone_pid_reports_zero():
    assert footprint_bytes(2**22) == 0
