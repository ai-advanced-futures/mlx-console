"""The screen draws what the controller reports, and the keys call it."""

from dataclasses import replace

from mlx_console.app import MlxConsoleApp, PanelBody, TextLine, key_bar_text
from mlx_console.bars import GIB
from mlx_console.controller import SlotState, SlotView
from mlx_console.system import SystemStats

STATS = SystemStats(
    mem_used_bytes=87 * GIB,
    mem_total_bytes=128 * GIB,
    gpu_pct=62.0,
    cpu_pct=9.0,
    temp_c=46,
)


class FakeController:
    """A controller that records the calls and starts nothing.

    `views()` returns `decision` and `chat` by reference, so most tests below read it once,
    or mutate `decision`/`chat` before the first read. `test_s_updates_the_title_before_any_tick`
    uses `FreshViewController` below instead, because it must tell a cached view from a
    freshly read one. [inferred]
    """

    def __init__(self):
        self.calls: list[str] = []
        self.decision = SlotView(
            slot="decision",
            model_id="clef",
            state=SlotState.UP,
            message="",
            tailnet_port=8443,
            footprint_bytes=30 * GIB,
            lines=["10:42:19 ready on 127.0.0.1:8001"],
        )
        self.chat = SlotView(
            slot="chat",
            model_id="qwen-chat",
            state=SlotState.LOADING,
            message="",
            tailnet_port=9443,
            footprint_bytes=0,
            lines=["10:42:33 starting"],
        )

    def views(self, *, with_footprint: bool = True, line_limit: int | None = None):
        return [self.decision, self.chat]

    def variant_choices(self):
        return ["clef", "clef-flash"]

    def start_all(self):
        self.calls.append("start_all")

    def poll(self):
        self.calls.append("poll")

    def toggle_slot(self, slot_id):
        self.calls.append(f"toggle:{slot_id}")

    def switch_variant(self):
        self.calls.append("switch_variant")

    def stop_all(self):
        self.calls.append("stop_all")


class FreshViewController(FakeController):
    """Like `FakeController`, but `views()` returns new `SlotView` copies instead of the
    same `decision`/`chat` objects, so a stale cache cannot pass by aliasing. [inferred]"""

    def views(self, *, with_footprint: bool = True, line_limit: int | None = None):
        return [replace(self.decision), replace(self.chat)]


def text_of(app, selector: str) -> str:
    return app.query_one(selector, TextLine).shown_text


async def test_the_screen_shows_the_bars_the_panels_and_the_keys():
    app = MlxConsoleApp(FakeController())
    async with app.run_test() as pilot:
        app.stats = STATS
        app.refresh_screen()
        await pilot.pause()
        assert "mlx-console" in text_of(app, "#top-bar")
        assert "46 °C" in text_of(app, "#top-bar")
        assert "87 / 128 GB" in text_of(app, "#mem-row")
        assert "62 %" in text_of(app, "#gpu-row")
        assert "9 %" in text_of(app, "#cpu-row")
        assert text_of(app, "#key-bar") == key_bar_text(["clef", "clef-flash"])

        decision_title = text_of(app, "#title-decision")
        assert "up" in decision_title
        assert "decision" in decision_title
        assert "clef" in decision_title
        assert "30.0 GB" in decision_title
        assert ":8443" in decision_title

        chat_title = text_of(app, "#title-chat")
        assert "loading" in chat_title
        assert ":9443" in chat_title

        assert "ready on 127.0.0.1:8001" in text_of(app, "#log-decision")
        assert "starting" in text_of(app, "#log-chat")


async def test_the_app_starts_both_models_and_polls_each_tick():
    controller = FakeController()
    app = MlxConsoleApp(controller, tick_seconds=0.05)
    async with app.run_test() as pilot:
        await pilot.pause(0.2)
    assert controller.calls[0] == "start_all"
    assert "poll" in controller.calls


async def test_tab_selects_the_other_panel():
    app = MlxConsoleApp(FakeController())
    async with app.run_test() as pilot:
        assert app.selected_slot == "decision"
        assert "selected" in app.query_one("#panel-decision").classes
        await pilot.press("tab")
        assert app.selected_slot == "chat"
        assert "selected" in app.query_one("#panel-chat").classes
        assert "selected" not in app.query_one("#panel-decision").classes
        await pilot.press("tab")
        assert app.selected_slot == "decision"


async def test_s_toggles_the_selected_slot_and_v_is_global():
    controller = FakeController()
    app = MlxConsoleApp(controller)
    async with app.run_test() as pilot:
        await pilot.press("s")
        await pilot.press("tab")
        await pilot.press("s")
        await pilot.press("v")
        await app.workers.wait_for_complete()  # the key actions run in a thread worker
    assert "toggle:decision" in controller.calls
    assert "toggle:chat" in controller.calls
    assert "switch_variant" in controller.calls


async def test_s_updates_the_title_before_any_tick():
    """The key action must not wait for the slow tick or footprint worker to show its
    effect. It runs in its own thread worker, so it keeps the screen alive while the
    controller works; the test waits for that worker, not for a tick. [inferred]"""
    controller = FreshViewController()

    def toggle_and_stop(slot_id):
        controller.calls.append(f"toggle:{slot_id}")
        controller.decision.state = SlotState.STOPPED

    controller.toggle_slot = toggle_and_stop
    app = MlxConsoleApp(controller, tick_seconds=1000, footprint_seconds=1000)
    async with app.run_test() as pilot:
        await pilot.press("s")
        await app.workers.wait_for_complete()
        await pilot.pause()
        assert "stopped" in text_of(app, "#title-decision")


async def test_q_leaves_the_screen_and_stops_no_model_itself():
    """The stop ladder takes seconds, so `q` must not run it on the event loop. The
    entry point frees the memory after run() returns; see test_main.py."""
    controller = FakeController()
    app = MlxConsoleApp(controller)
    async with app.run_test() as pilot:
        await pilot.press("q")
        await pilot.pause()
        assert not app.is_running
    assert "stop_all" not in controller.calls


async def test_a_slot_message_is_shown_in_the_panel_title():
    controller = FakeController()
    controller.chat.state = SlotState.STOPPED
    controller.chat.message = "not downloaded: run apply.sh"
    app = MlxConsoleApp(controller)
    async with app.run_test() as pilot:
        app.refresh_screen()
        await pilot.pause()
        assert "not downloaded: run apply.sh" in text_of(app, "#title-chat")


async def test_a_panel_shows_the_newest_log_line():
    """The body is a tail view: a log longer than the panel must scroll to the end,
    or the owner reads the oldest lines of the buffer for ever."""
    controller = FakeController()
    controller.decision.lines = [f"line {number}" for number in range(200)]
    app = MlxConsoleApp(controller, tick_seconds=1000, footprint_seconds=1000)
    async with app.run_test(size=(120, 30)) as pilot:
        app.refresh_screen()
        await pilot.pause()
        body = app.query_one("#body-decision", PanelBody)
        assert body.max_scroll_y > 0  # the log is longer than the panel
        assert body.scroll_offset.y == body.max_scroll_y
