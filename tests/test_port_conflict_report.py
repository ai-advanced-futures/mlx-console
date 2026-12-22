"""A busy port keeps the pid and the command where a narrow screen can show them.

The panel title is one row that does not wrap, so a long command used to cut the
message before the pid, and nothing wrote it anywhere else. These tests hold the
pid in front and keep the whole line in the panel body and in the log.
"""

from mlx_console.controller import SlotState
from mlx_console.ports import PortOwner
from test_controller import log_file, make_controller

LONG_COMMAND = (
    "/opt/homebrew/Cellar/python@3.12/3.12.7/Frameworks/Python.framework/Versions/3.12"
    "/Resources/Python.app/Contents/MacOS/Python -c import time; time.sleep(300)"
)


def _busy(tmp_path, command=LONG_COMMAND):
    controller, made, _ = make_controller(
        tmp_path,
        port_check=lambda port: PortOwner(pid=5618, command=command),
    )
    controller.start_slot("chat")
    view = [item for item in controller.views() if item.slot == "chat"][0]
    return controller, made, view


def test_the_pid_comes_before_the_command(tmp_path):
    """A title cut to the first 40 characters must still name the process."""
    _, made, view = _busy(tmp_path)

    assert view.state is SlotState.STOPPED
    assert made == []  # nothing started
    assert "5618" in view.message[:40]
    assert view.message.index("5618") < view.message.index("/opt/homebrew")


def test_the_whole_line_reaches_the_panel_body(tmp_path):
    """The body wraps, so the command is readable at any width."""
    _, _, view = _busy(tmp_path)

    assert view.lines[-1] == view.message
    assert "time.sleep(300)" in view.lines[-1]


def test_the_whole_line_reaches_the_log(tmp_path):
    """The log keeps the command after the title is gone and the app has closed."""
    _, _, view = _busy(tmp_path)

    written = log_file(tmp_path, view.model_id).read_text()
    assert "5618" in written
    assert "time.sleep(300)" in written


def test_an_unknown_command_leaves_no_trailing_space(tmp_path):
    """`port_owner` reports an empty command when ps cannot read the process."""
    _, _, view = _busy(tmp_path, command="")

    assert view.message == "port 8003 busy: pid 5618"
