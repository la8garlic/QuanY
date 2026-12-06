#!/usr/bin/env python3
"""Real-time typing-speed meter for 泉涌 QuanY, built entirely on the agent bridge.

It subscribes to the read-only event stream, derives session statistics from the
character-count telemetry, and writes the result back into the status bar slot.

It never receives document text: the bridge only publishes per-edit character counts,
so this script cannot see what you are writing.

Usage
-----
    python examples/typing-speed.py                 # uses `quany` from PATH
    python examples/typing-speed.py --cli ./target/release/quany-cli.exe
    python examples/typing-speed.py --workspace C:\\path\\to\\QuanY-Data
    python examples/typing-speed.py --interval 5 --idle 60

Prerequisites
-------------
* QuanY must already be running. `watch` never launches the GUI; it exits with code 3
  (not_running) if no instance is listening.
* `quany` must be on PATH, or pass --cli. Build it with:
      cargo build -p quany-cli --release

Press Ctrl+C to stop. The status slot is cleared on exit, and it also expires on its
own after --ttl seconds if this script is killed outright.

Only the Python 3 standard library is used.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import threading
import time

# Event topic to subscribe to. `activity` carries the per-edit character counts.
TOPIC = "activity"
# Slot identity in the status bar. Must match ^[a-z0-9][a-z0-9_-]{0,31}$.
SOURCE = "typing-speed"
# Slot lifetime. Comfortably longer than the refresh interval, so a stalled script
# cannot leave stale text behind forever.
TTL_SECS = 15


class Session:
    """Tracks net characters typed and how long the user was actually typing.

    A pause longer than `idle` seconds is treated as a break and excluded from the
    active duration, so stepping away does not drag the speed down.
    """

    def __init__(self, idle: float) -> None:
        self.idle = idle
        self.inserted = 0
        self.deleted = 0
        self.active = 0.0
        self.last: float | None = None
        self.events = 0
        self.lock = threading.Lock()

    def add(self, inserted: int, deleted: int) -> None:
        now = time.monotonic()
        with self.lock:
            if self.last is not None:
                gap = now - self.last
                if gap <= self.idle:
                    self.active += gap
            self.last = now
            self.inserted += inserted
            self.deleted += deleted
            self.events += 1

    def snapshot(self) -> tuple[int, float, int]:
        """Return (net characters, characters per minute, events seen)."""
        with self.lock:
            net = self.inserted - self.deleted
            minutes = self.active / 60.0
            speed = net / minutes if minutes > 0 and net > 0 else 0.0
            return net, speed, self.events


def read_events(process: subprocess.Popen[str], session: Session, state: dict) -> None:
    """Consume the NDJSON stream until the editor closes it."""
    assert process.stdout is not None
    for line in process.stdout:
        line = line.strip()
        if not line:
            continue
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            # A non-JSON line means the stream is not what we asked for; keep reading
            # so a transient frame cannot end the session.
            continue
        kind = event.get("event")
        if kind == "activity":
            session.add(
                int(event.get("inserted_chars", 0)),
                int(event.get("deleted_utf16", 0)),
            )
        elif kind == "lagged":
            # We fell behind and the bridge dropped events for us. Say so rather than
            # silently reporting an undercount.
            print(
                f"[typing-speed] warning: dropped {event.get('dropped', '?')} events",
                file=sys.stderr,
                flush=True,
            )
        elif kind == "subscribed":
            print(
                f"[typing-speed] subscribed to {event.get('topics') or 'all topics'} "
                f"(protocol v{event.get('protocol_version')})",
                file=sys.stderr,
                flush=True,
            )
        state["kind"] = kind


def publish(cli: list[str], text: str) -> None:
    """Write one slot. Failures are reported but never abort the session."""
    command = cli + ["status-slot", "--source", SOURCE, "--text", text, "--ttl", str(TTL_SECS)]
    try:
        result = subprocess.run(command, capture_output=True, text=True, timeout=10)
    except (OSError, subprocess.TimeoutExpired) as error:
        print(f"[typing-speed] could not write the status slot: {error}", file=sys.stderr)
        return
    if result.returncode != 0:
        detail = (result.stderr or result.stdout).strip()
        print(f"[typing-speed] status slot rejected: {detail}", file=sys.stderr)


def clear(cli: list[str]) -> None:
    """Remove the slot so no stale text is left in the status bar."""
    command = cli + ["status-slot", "--source", SOURCE, "--clear"]
    try:
        subprocess.run(command, capture_output=True, text=True, timeout=10)
    except (OSError, subprocess.TimeoutExpired) as error:
        print(f"[typing-speed] could not clear the status slot: {error}", file=sys.stderr)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cli", default="quany", help="path to the quany executable")
    parser.add_argument("--workspace", help="only talk to this QuanY library directory")
    parser.add_argument(
        "--interval", type=float, default=2.0, help="status bar refresh interval in seconds"
    )
    parser.add_argument(
        "--idle",
        type=float,
        default=30.0,
        help="a pause longer than this many seconds is not counted as typing time",
    )
    args = parser.parse_args()

    cli = [args.cli]
    if args.workspace:
        cli += ["--workspace", args.workspace]

    session = Session(idle=args.idle)
    state: dict = {"kind": None}
    # Ctrl+C is the documented way to stop, so it must not be reported as a broken stream.
    interrupted = False

    watch = subprocess.Popen(
        cli + ["watch", "--topics", TOPIC],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
        bufsize=1,
    )
    reader = threading.Thread(target=read_events, args=(watch, session, state), daemon=True)
    reader.start()

    print(
        "[typing-speed] watching. Type in QuanY, then press Ctrl+C to stop.",
        file=sys.stderr,
        flush=True,
    )
    try:
        while watch.poll() is None:
            time.sleep(args.interval)
            if watch.poll() is not None:
                break
            net, speed, events = session.snapshot()
            # Before the first edit there is nothing to report, and a "本次 0 字 · 0 字/分"
            # placeholder would only overwrite whatever another tool put in the bar.
            if events == 0:
                continue
            publish(cli, f"本次 {net:,} 字 · {speed:.0f} 字/分")
    except KeyboardInterrupt:
        interrupted = True
        print("\n[typing-speed] stopping.", file=sys.stderr, flush=True)
    finally:
        clear(cli)
        if watch.poll() is None:
            watch.terminate()
            try:
                watch.wait(timeout=5)
            except subprocess.TimeoutExpired:
                watch.kill()

    if not interrupted and watch.returncode not in (0, None):
        detail = ""
        if watch.stderr is not None:
            detail = watch.stderr.read().strip()
        print(f"[typing-speed] watch exited with {watch.returncode}: {detail}", file=sys.stderr)
        return 1

    net, speed, events = session.snapshot()
    print(
        f"[typing-speed] session: {net:,} net characters, {speed:.0f} chars/min "
        f"over {session.active / 60:.1f} active minutes ({events} events)",
        file=sys.stderr,
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
