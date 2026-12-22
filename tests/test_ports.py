"""The port check names the process that holds a local port."""

import os
import socket
import subprocess
import sys

from mlx_console.procinfo import command_line, is_alive
from mlx_console.ports import PortOwner, listening_pid, parse_lsof_pid, port_owner

LISTENER = "import socket, time; s = socket.socket(); s.bind(('127.0.0.1', {port})); s.listen(5); print('bound', flush=True); time.sleep(30)"


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def test_the_lsof_fields_give_the_pid():
    assert parse_lsof_pid("p12345\ncpython3.12\n") == 12345
    assert parse_lsof_pid("") is None


def test_a_free_port_has_no_owner():
    assert port_owner(free_port()) is None


def start_listener(spawn, port: int, address: str = "127.0.0.1") -> subprocess.Popen:
    """A child that holds `port` on `address` until the test is over."""
    child = spawn(
        [sys.executable, "-c", LISTENER.format(port=port).replace("127.0.0.1", address)],
        stdout=subprocess.PIPE,
        text=True,
    )
    assert child.stdout is not None
    assert child.stdout.readline().strip() == "bound"
    return child


def test_a_held_port_names_the_pid_and_the_command(wait_for, spawn):
    port = free_port()
    child = start_listener(spawn, port)
    assert wait_for(lambda: port_owner(port) is not None)
    owner = port_owner(port)
    assert isinstance(owner, PortOwner)
    assert owner.pid == child.pid
    assert "socket" in owner.command
    assert listening_pid(port) == child.pid


def test_a_port_held_on_every_address_is_also_found(wait_for, spawn):
    """A model that binds every address also blocks a 127.0.0.1 bind, so the check
    must find it too. [inferred]"""
    port = free_port()
    child = start_listener(spawn, port, address="0.0.0.0")
    assert wait_for(lambda: port_owner(port) is not None)
    owner = port_owner(port)
    assert owner is not None and owner.pid == child.pid


def test_process_facts_for_this_process():
    assert is_alive(os.getpid())
    assert not is_alive(2**22)
    assert "python" in (command_line(os.getpid()) or "")
    assert command_line(2**22) is None
