"""The mlx-console screen: system bars, two log panels, and a key bar."""

from __future__ import annotations

import threading
from collections.abc import Callable, Iterator, Sequence
from functools import partial

from rich.text import Text
from textual.app import App, ComposeResult
from textual.binding import Binding
from textual.containers import Horizontal, Vertical, VerticalScroll
from textual.widgets import Static
from textual.worker import get_current_worker

from .bars import format_gb, format_model_memory, format_pct, render_bar, render_mem_bar
from .controller import SlotState
from .system import SystemStats

BAR_WIDTH = 48
KEY_BAR_TEMPLATE = "tab panel   s stop/start   v {variants}   q quit + free memory"
PANEL_LINES = 500
STATE_MARK = {
    SlotState.UP: "[#3fb950]●[/]",
    SlotState.CRASHED: "[#f85149]●[/]",
    SlotState.LOADING: "[#9a9a9a]●[/]",
    SlotState.STOPPED: "[#5a5a5a]●[/]",
}


def key_bar_text(variants: Sequence[str]) -> str:
    """The key bar row. The variant names come from the registry, so a rename in
    models.toml cannot leave this row with the old name."""
    return KEY_BAR_TEMPLATE.format(variants=" ⇄ ".join(variants))


class TextLine(Static):
    """A label that remembers its text, so a test can read it back.

    `Static.renderable` changed between Textual versions. `shown_text` is ours.
    """

    def __init__(self, text: str = "", **kwargs) -> None:
        super().__init__(text, **kwargs)
        self._value: str | Text = text

    @property
    def shown_text(self) -> str:
        return self._value if isinstance(self._value, str) else self._value.plain

    def set_text(self, value: str | Text) -> bool:
        """Draw this text and report whether it differs from the text before."""
        if value == self._value:
            return False  # the same text as last time: no re-render and no layout pass
        self._value = value
        self.update(value)
        return True


class PanelBody(VerticalScroll):
    """The log body of a panel. It never takes the focus, so `tab` stays free.

    The body follows the newest line: a new log line scrolls the view to the end,
    the same way `tail -f` does. Without this the view stays at the top of the
    buffer and the owner never sees the line that just arrived.
    """

    can_focus = False
    can_focus_children = False

    def follow_tail(self) -> None:
        """Scroll to the newest line, after the new text has its layout."""
        self.call_after_refresh(self.scroll_end, animate=False)


class MlxConsoleApp(App):
    """The one screen of mlx-console."""

    CSS = """
    Screen { layout: vertical; }
    #top-bar { height: 1; color: #9a9a9a; }
    .meter { height: 1; color: #9a9a9a; }
    #panels { height: 1fr; }
    .panel { width: 1fr; border: round #5a5a5a; }
    .panel.selected { border: round #1e90ff; }
    .panel-title { height: 2; color: #e6e6e6; border-bottom: solid #3a3a3a; }
    .panel.selected .panel-title { border-bottom: solid #1e90ff; }
    #key-bar { height: 1; color: #9a9a9a; }
    """

    BINDINGS = [
        Binding("tab", "select_other_panel", "panel", priority=True),
        Binding("s", "toggle_slot", "stop/start", priority=True),
        Binding("v", "switch_variant", "variant", priority=True),
        Binding("q", "quit_and_free", "quit + free memory", priority=True),
        Binding("ctrl+c", "quit_and_free", "quit + free memory", priority=True),
    ]

    def __init__(
        self,
        controller,
        *,
        stats_source: Callable[[], Iterator[SystemStats]] | None = None,
        tick_seconds: float = 1.0,
        footprint_seconds: float = 4.0,
    ) -> None:
        super().__init__()
        self.controller = controller
        self.stats_source = stats_source
        self.tick_seconds = tick_seconds
        self.footprint_seconds = footprint_seconds  # vmmap is slower than one tick, so the footprint gets its own interval [inferred]
        self.stats: SystemStats | None = None
        self.stats_error: str = ""
        # The tick worker, the footprint worker, and the toggle/switch key actions all write
        # this; every draw reads it. The most recent write wins: a key action's cheap redraw
        # can briefly overwrite a fresh footprint, which then reappears on the next footprint
        # tick. [inferred]
        # All three call into the controller from their own thread at the same time; the
        # controller's own lock serializes them, so only the order of these draws is open to
        # question, never the state inside the controller. [inferred]
        self._cached_views = self._read_views()
        self.slot_ids = [view.slot for view in self._cached_views]
        self.selected_slot = self.slot_ids[0]  # the registry needs one slot to load at all
        self.key_bar = key_bar_text(controller.variant_choices())
        # One gate for each worker group. A pass that takes longer than its interval
        # must not let the next pass start the same reads next to it. [inferred]
        self._gates = {name: threading.Lock() for name in ("tick", "footprint", "key")}

    def compose(self) -> ComposeResult:
        yield TextLine(id="top-bar")
        yield TextLine(id="mem-row", classes="meter")
        yield TextLine(id="gpu-row", classes="meter")
        yield TextLine(id="cpu-row", classes="meter")
        with Horizontal(id="panels"):
            for slot_id in self.slot_ids:
                with Vertical(id=f"panel-{slot_id}", classes="panel"):
                    yield TextLine(id=f"title-{slot_id}", classes="panel-title")
                    with PanelBody(id=f"body-{slot_id}"):
                        yield TextLine(id=f"log-{slot_id}")
        yield TextLine(self.key_bar, id="key-bar")

    def on_mount(self) -> None:
        self.refresh_screen()  # paint the stopped screen before any slow call
        if self.stats_source is not None:
            threading.Thread(target=self._read_stats, daemon=True).start()
        # start_all calls lsof and the snapshot resolve once per slot, so it can
        # take seconds; off the event loop it cannot hold the first draw. [inferred]
        self.run_worker(self.controller.start_all, thread=True, group="start", name="start_all")
        self.set_interval(self.tick_seconds, partial(self._tick, poll=True, with_footprint=False, group="tick"))
        self.set_interval(
            self.footprint_seconds,
            partial(self._tick, poll=False, with_footprint=True, group="footprint"),
        )

    def _read_stats(self) -> None:
        assert self.stats_source is not None
        try:
            for stats in self.stats_source():
                self.stats = stats
                self.stats_error = ""
        except OSError as exc:  # macmon is missing or will not start [inferred]
            self.stats_error = f"macmon: {exc}"
            return
        self.stats_error = "macmon: stream ended"  # the process exited; no more lines will come [inferred]

    def _read_views(self, *, with_footprint: bool = True) -> list:
        """The controller views for one draw, cut to the lines the panel shows."""
        return self.controller.views(with_footprint=with_footprint, line_limit=PANEL_LINES)

    def _tick(self, *, poll: bool, with_footprint: bool, group: str) -> None:
        # poll() and the no-footprint views() stay cheap (no vmmap), but they still touch the
        # health check and the process pipes, so they run off the drawing thread; only the
        # draw itself returns to the main thread. vmmap is the slow part (about two seconds
        # per live slot), so it runs on its own, longer interval. [inferred]
        self.run_worker(
            partial(self._poll_and_draw, poll=poll, with_footprint=with_footprint, group=group),
            thread=True,
            exclusive=True,
            group=group,
            name=group,
        )

    def _poll_and_draw(self, *, poll: bool, with_footprint: bool, group: str) -> None:
        """Read the controller in this worker thread, then draw on the main thread."""
        worker = get_current_worker()
        gate = self._gates[group]
        # The cancel check comes first, and the gate stops a second pass of the same
        # group: Textual cannot stop a thread worker, so without these two a slow pass
        # would run its reads again next to the pass before it. [inferred]
        if worker.is_cancelled or not gate.acquire(blocking=False):
            return
        try:
            if poll:
                self.controller.poll()
            views = self._read_views(with_footprint=with_footprint)
            if worker.is_cancelled or not self.is_running:
                return  # a cancelled worker or a closed app draws nothing; the next tick repairs the screen [inferred]
            self._cached_views = views
            self.call_from_thread(self._draw, views)
        finally:
            gate.release()

    def _run_key_action(self, work: Callable[[], None], name: str) -> None:
        """Run a controller call for a key press off the event loop, then redraw.

        `toggle_slot` and `switch_variant` run lsof, the snapshot resolve, and the
        stop ladder (SIGTERM, then SIGKILL), so each one can take seconds. On the
        event loop they would hold every other key press and every repaint for that
        time, which is why `start_all` already runs in a thread worker.
        """

        def job() -> None:
            work()
            # The cheap read (no vmmap) shows the effect at once, without a tick.
            self._poll_and_draw(poll=False, with_footprint=False, group="key")

        self.run_worker(job, thread=True, group="key", name=name)

    def refresh_screen(self) -> None:
        """Draw the cached views and the current system numbers. This never blocks on
        vmmap; the footprint shown can lag the real value by up to footprint_seconds. [inferred]"""
        self._draw(self._cached_views)

    def _draw(self, views_list) -> None:
        views = {view.slot: view for view in views_list}
        stats = self.stats
        temperature = f"{stats.temp_c} °C" if stats else "-- °C"
        status = self.stats_error or temperature  # a macmon message wins the row over the temperature [inferred]
        self.query_one("#top-bar", TextLine).set_text(
            Text.from_markup("[#e6e6e6]●[/] mlx-console").append(
                Text(f"   {status}")
            )
        )

        used = stats.mem_used_bytes if stats else 0
        total = stats.mem_total_bytes if stats else 0
        mem_bar = render_mem_bar(
            [view.footprint_bytes for view in views_list],
            used_bytes=used,
            total_bytes=total,
            width=BAR_WIDTH,
        )
        self.query_one("#mem-row", TextLine).set_text(
            Text.from_markup(f"mem  {mem_bar}  ") + Text(format_gb(used, total))
        )
        for row, value in (("gpu", stats.gpu_pct if stats else 0), ("cpu", stats.cpu_pct if stats else 0)):
            self.query_one(f"#{row}-row", TextLine).set_text(
                f"{row}  {render_bar(value / 100, BAR_WIDTH)}  {format_pct(value)}"
            )

        for slot_id, view in views.items():
            title = Text.from_markup(STATE_MARK.get(view.state, "●"))
            title.append(f" {view.state.value}  {view.slot} · {view.model_id}")
            if view.footprint_bytes:
                title.append(f"   {format_model_memory(view.footprint_bytes)}")
            title.append(f" · :{view.tailnet_port}")
            if view.message:
                title.append(f"   {view.message}")
            self.query_one(f"#title-{slot_id}", TextLine).set_text(title)
            if self.query_one(f"#log-{slot_id}", TextLine).set_text(Text("\n".join(view.lines))):
                self.query_one(f"#body-{slot_id}", PanelBody).follow_tail()
            panel = self.query_one(f"#panel-{slot_id}")
            panel.set_class(slot_id == self.selected_slot, "selected")

    def action_select_other_panel(self) -> None:
        """`tab`: select the other panel."""
        index = self.slot_ids.index(self.selected_slot)
        self.selected_slot = self.slot_ids[(index + 1) % len(self.slot_ids)]
        self.refresh_screen()

    def action_toggle_slot(self) -> None:
        """`s`: stop or start the model of the selected panel."""
        slot_id = self.selected_slot
        self._run_key_action(partial(self.controller.toggle_slot, slot_id), "toggle")

    def action_switch_variant(self) -> None:
        """`v`: change the Clef variant. It is global."""
        self._run_key_action(self.controller.switch_variant, "switch_variant")

    def action_quit_and_free(self) -> None:
        """`q` and ctrl+c: leave the screen.

        The entry point stops every model process after `run()` returns, the same
        way it does for SIGTERM, so the stop ladder has one owner and never holds
        the event loop. [inferred]
        """
        self.exit()
