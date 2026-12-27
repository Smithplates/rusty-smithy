"""Time a local Linux workload, optionally measuring its cgroup v2 peak."""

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


def _wait(fd, event, deadline):
    poll = select.poll()
    poll.register(fd, event)
    remaining = deadline - monotonic_ns()
    if remaining <= 0 or not poll.poll((remaining + 999_999) // 1_000_000):
        raise TimeoutError


def _wait_empty(leaf, deadline):
    with (leaf / "cgroup.events").open() as events:
        while "populated 1" in events.read().splitlines():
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
) -> tuple[int, int | None]:
    """Return elapsed ns and peak bytes. Call from a single-threaded runner.

    Redirect output to files only: the runner waits without draining pipes.
    """
    if not isinstance(command, list) or not command or not command[0]:
        raise ValueError("expected a nonempty command")

    with ExitStack() as stack:
        leaf = None
        if parent is not None:
            if threading.active_count() != 1:
                raise RuntimeError("cgroup launch requires a single-threaded runner")
            leaf = Path(mkdtemp(prefix="measure-", dir=parent.resolve()))
            stack.callback(leaf.rmdir)
            (leaf / "memory.peak").stat()  # Fail before exec without +memory.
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
            wall_ns = monotonic_ns() - start
            lines = (leaf / "memory.events").read_text().splitlines()
            events = dict(line.split() for line in lines)
            if int(events["oom"]) or int(events["oom_kill"]):
                raise RuntimeError("workload cgroup ran out of memory")
            return wall_ns, int((leaf / "memory.peak").read_text())
        except BaseException as error:
            if leaf is None:
                with suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)
            else:
                kill.write(b"1")
                _wait_empty(leaf, monotonic_ns() + 5_000_000_000)
            if isinstance(error, TimeoutError):
                raise subprocess.TimeoutExpired(command, timeout) from error
            raise
