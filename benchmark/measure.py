"""Time a local Linux workload and optionally collect cgroup v2 counters."""

import os
import select
import signal
import subprocess
import threading
from contextlib import ExitStack, suppress
from pathlib import Path
from tempfile import mkdtemp
from time import monotonic_ns
from typing import BinaryIO


class OutOfMemory(RuntimeError):
    """The workload cgroup reported an OOM event."""


CPU_FIELDS = {
    "usage_usec",
    "user_usec",
    "system_usec",
    "nr_periods",
    "nr_throttled",
    "throttled_usec",
}


def _counter(path, value):
    if not value.isascii() or not value.isdecimal():
        raise ValueError(f"invalid counter in {path}: {value!r}")
    return int(value)


def _counters(path, required):
    counters = {}
    for line in path.read_text().splitlines():
        fields = line.split()
        if len(fields) != 2 or fields[0] in counters:
            raise ValueError(f"invalid counter row in {path}: {line!r}")
        name, value = fields
        counters[name] = _counter(path, value)
    if missing := required - counters.keys():
        raise ValueError(f"missing counters in {path}: {sorted(missing)}")
    return counters


def _read_usage(leaf, accounting):
    events = _counters(leaf / "memory.events", {"oom", "oom_kill"})
    path = leaf / "memory.peak"
    peak = _counter(path, path.read_text().removesuffix("\n"))
    if accounting is not None:
        accounting.update(memory_events=events, peak_bytes=peak)
        accounting["cpu_stat"] = _counters(leaf / "cpu.stat", CPU_FIELDS)
    return peak, events


def _wait(fd, event, deadline):
    poll = select.poll()
    poll.register(fd, event)
    remaining = deadline - monotonic_ns()
    if remaining <= 0 or not poll.poll((remaining + 999_999) // 1_000_000):
        raise TimeoutError


def _wait_empty(leaf, deadline):
    with (leaf / "cgroup.events").open() as events:
        while True:
            lines = events.read().splitlines()
            if "populated 0" in lines:
                return
            if "populated 1" not in lines:
                raise RuntimeError("Missing cgroup population state")
            _wait(events, select.POLLPRI, deadline)
            events.seek(0)


def measure(
    command: list[str],
    cwd: Path,
    parent: Path | None,
    timeout: float = 120,
    *,
    env: dict[str, str] | None = None,
    stdout: BinaryIO | None = None,
    stderr: BinaryIO | None = None,
    accounting: dict | None = None,
) -> tuple[int, int | None]:
    """Return elapsed ns and peak bytes. Call from a single-threaded runner.

    Redirect output to files only: the runner waits without draining pipes.
    Pass a dict for full CPU and memory accounting, including failed runs.
    The parent must have both controllers enabled for its children.
    """
    if not isinstance(command, list) or not command or not command[0]:
        raise ValueError("expected a nonempty command")
    if accounting is not None:
        if not isinstance(accounting, dict):
            raise TypeError("accounting must be a dict")
        if parent is None or not {"cpu", "memory"}.issubset(
            (parent / "cgroup.subtree_control").read_text().split()
        ):
            raise RuntimeError(
                "accounting requires delegated cpu and memory controllers"
            )

    with ExitStack() as stack:
        leaf = None
        if parent is not None:
            if threading.active_count() != 1:
                raise RuntimeError("cgroup launch requires a single-threaded runner")
            leaf = Path(mkdtemp(prefix="measure-", dir=parent.resolve()))
            stack.callback(leaf.rmdir)
            if accounting is None:
                (leaf / "memory.peak").stat()  # Fail before exec without +memory.
            else:
                _read_usage(leaf, {})  # Validate all counters before exec.
            kill = stack.enter_context((leaf / "cgroup.kill").open("wb", buffering=0))
            procs = stack.enter_context((leaf / "cgroup.procs").open("wb", buffering=0))
            fd = procs.fileno()

            def gate():
                # Writing 0 moves the calling child. Exec requires a successful write.
                os.write(fd, b"0")

        start = monotonic_ns()
        deadline = start + int(timeout * 1_000_000_000)
        process = stack.enter_context(
            subprocess.Popen(
                command,
                cwd=cwd,
                env=env,
                stdout=stdout,
                stderr=stderr,
                start_new_session=leaf is None,
                preexec_fn=gate if leaf else None,  # noqa: PLW1509 - single-threaded above
            )
        )
        try:
            # Avoid Popen.wait(timeout)'s exponential polling delay on Python 3.11.
            pidfd = os.pidfd_open(process.pid)
            stack.callback(os.close, pidfd)
            _wait(pidfd, select.POLLIN, deadline)
            if status := process.wait():
                raise subprocess.CalledProcessError(status, command)
            if leaf is None:
                try:
                    os.killpg(process.pid, 0)
                except ProcessLookupError:
                    return monotonic_ns() - start, None
                raise RuntimeError("CLI left its process group running")

            _wait_empty(leaf, deadline)
        except BaseException as error:
            if leaf is None:
                with suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)
            else:
                kill.write(b"1")
                _wait_empty(leaf, monotonic_ns() + 5_000_000_000)
                if accounting is not None:
                    accounting["wall_ns"] = monotonic_ns() - start
                    _read_usage(leaf, accounting)
            if isinstance(error, TimeoutError):
                raise subprocess.TimeoutExpired(command, timeout) from error
            raise

        wall_ns = monotonic_ns() - start
        if accounting is not None:
            accounting["wall_ns"] = wall_ns
        peak, events = _read_usage(leaf, accounting)
        if events["oom"] or events["oom_kill"]:
            raise OutOfMemory("workload cgroup ran out of memory")
        return wall_ns, peak
