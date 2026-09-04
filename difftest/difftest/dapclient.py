"""A minimal Debug Adapter Protocol client.

Only what the differential harness needs: spawn an adapter, correlate responses to
requests, and let the caller block on events. Deliberately not a general DAP library —
every debugger we diff speaks the same wire format, and a small readable client is easier
to trust than a dependency when the whole point of this harness is to be the thing that
catches wrong answers.
"""

from __future__ import annotations

import json
import queue
import subprocess
import threading
import time
from typing import Any


class DapError(RuntimeError):
    pass


class DapTimeout(DapError):
    pass


class DapExited(DapError):
    """The adapter process is gone. Distinct from a failed request because nothing after
    it can be asked: a loop that treats it as one more failure records the same absence
    hundreds of times, and hides which request it was that killed the adapter."""


class DapClient:
    """Speaks DAP over a child process's stdin/stdout."""

    def __init__(self, argv: list[str], cwd: str | None = None, log: list | None = None):
        self._proc = subprocess.Popen(
            argv,
            cwd=cwd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
        )
        self._seq = 0
        self._lock = threading.Lock()
        self._pending: dict[int, queue.Queue] = {}
        self._events: queue.Queue = queue.Queue()
        # Every event is also kept, so a wait_event() for something that already arrived
        # does not hang. DAP events are not ordered relative to our requests.
        self._seen: list[dict] = []
        self._seen_lock = threading.Lock()
        self._log = log if log is not None else []
        self._closed = False

        self._reader = threading.Thread(target=self._read_loop, daemon=True, name="dap-reader")
        self._reader.start()
        self._stderr = threading.Thread(target=self._drain_stderr, daemon=True, name="dap-stderr")
        self._stderr.start()

    # ------------------------------------------------------------------ plumbing

    def _drain_stderr(self) -> None:
        try:
            for line in iter(self._proc.stderr.readline, b""):
                self._log.append(("stderr", line.decode("utf-8", "replace").rstrip()))
        except Exception:
            pass

    def _read_loop(self) -> None:
        stream = self._proc.stdout
        try:
            while True:
                headers = {}
                while True:
                    line = stream.readline()
                    if not line:
                        return
                    line = line.strip()
                    if not line:
                        break
                    key, _, value = line.decode("ascii", "replace").partition(":")
                    headers[key.strip().lower()] = value.strip()
                length = int(headers.get("content-length", 0))
                if length <= 0:
                    continue
                body = b""
                while len(body) < length:
                    chunk = stream.read(length - len(body))
                    if not chunk:
                        return
                    body += chunk
                self._dispatch(json.loads(body.decode("utf-8")))
        except Exception as exc:  # reader must never take the process down silently
            self._log.append(("reader-error", repr(exc)))
        finally:
            self._closed = True
            # Unblock anyone waiting on a response that will now never arrive.
            for q in list(self._pending.values()):
                q.put(None)
            self._events.put(None)

    def _dispatch(self, msg: dict) -> None:
        self._log.append(("recv", msg))
        kind = msg.get("type")
        if kind == "response":
            q = self._pending.pop(msg.get("request_seq"), None)
            if q is not None:
                q.put(msg)
        elif kind == "event":
            with self._seen_lock:
                self._seen.append(msg)
            self._events.put(msg)

    def _send(self, msg: dict) -> None:
        body = json.dumps(msg).encode("utf-8")
        header = f"Content-Length: {len(body)}\r\n\r\n".encode("ascii")
        self._log.append(("send", msg))
        if self._closed or self._proc.poll() is not None:
            raise DapExited(f"adapter exited before {msg.get('command')} could be sent")
        try:
            self._proc.stdin.write(header + body)
            self._proc.stdin.flush()
        except OSError as exc:
            raise DapExited(f"adapter exited as {msg.get('command')} was sent: {exc}") from None

    # ------------------------------------------------------------------ api

    def request_async(self, command: str, arguments: dict | None = None) -> queue.Queue:
        """Send a request and return a queue that will receive its response."""
        with self._lock:
            self._seq += 1
            seq = self._seq
        q: queue.Queue = queue.Queue()
        self._pending[seq] = q
        self._send(
            {"seq": seq, "type": "request", "command": command, "arguments": arguments or {}}
        )
        return q

    def request(
        self, command: str, arguments: dict | None = None, timeout: float = 30.0, required: bool = True
    ) -> dict:
        response = self.await_response(self.request_async(command, arguments), command, timeout)
        if required and not response.get("success", False):
            raise DapError(f"{command} failed: {response.get('message')!r}")
        return response

    def await_response(self, q: queue.Queue, command: str, timeout: float = 30.0) -> dict:
        try:
            response = q.get(timeout=timeout)
        except queue.Empty:
            raise DapTimeout(f"no response to {command} within {timeout}s") from None
        if response is None:
            raise DapExited(f"adapter exited before responding to {command}")
        return response

    def wait_event(self, name: str | tuple[str, ...], timeout: float = 30.0) -> dict:
        """Block until an event named `name` arrives, including one already received.

        `name` may be a tuple, in which case the first event carrying any of those names
        is returned, in arrival order. That is how a wait for `stopped` also hears the
        program end: a `stopped` after `terminated` cannot arrive, so waiting for it alone
        is waiting out a timeout for nothing.

        Every event is delivered exactly once. `_seen` is the set of events not yet handed
        out; the queue is only the wake-up. An event taken from `_seen` here is still in
        the queue, and when it comes out of the queue later it is skipped because it is
        no longer in `_seen` -- before that check existed, an adapter that wrote `stopped`
        before its `next` response had that one event returned for two consecutive waits,
        and the second stackTrace was asked of a running program. Identity, not equality:
        two events can be equal dicts.
        """
        names = (name,) if isinstance(name, str) else tuple(name)
        with self._seen_lock:
            for i, event in enumerate(self._seen):
                if event.get("event") in names:
                    self._seen.pop(i)
                    return event
        deadline = time.monotonic() + timeout
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise DapTimeout(f"event {name!r} did not arrive within {timeout}s")
            try:
                event = self._events.get(timeout=remaining)
            except queue.Empty:
                raise DapTimeout(f"event {name!r} did not arrive within {timeout}s") from None
            if event is None:
                raise DapExited(f"adapter exited before event {name!r}")
            with self._seen_lock:
                pending = next((i for i, e in enumerate(self._seen) if e is event), None)
                if pending is None:
                    continue  # already handed out from `_seen` by an earlier wait
                if event.get("event") not in names:
                    continue  # not ours; stays in `_seen` for whoever waits for it
                self._seen.pop(pending)
            return event

    def take_events(self, name: str) -> list[dict]:
        """Every event named `name` received so far and not yet handed out, in arrival
        order, removed from the not-yet-delivered set. For events nobody blocks on but
        a capture wants to see -- a `breakpoint` changed event carrying a message about a
        condition that failed to evaluate."""
        with self._seen_lock:
            taken = [e for e in self._seen if e.get("event") == name]
            self._seen = [e for e in self._seen if e.get("event") != name]
        return taken

    def body(self, response: dict) -> dict[str, Any]:
        return response.get("body") or {}

    def close(self) -> None:
        try:
            if not self._closed:
                self.request("disconnect", {"terminateDebuggee": True}, timeout=5, required=False)
        except Exception:
            pass
        for stream in (self._proc.stdin, self._proc.stdout, self._proc.stderr):
            try:
                stream.close()
            except Exception:
                pass
        try:
            self._proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self._proc.kill()

    def __enter__(self) -> "DapClient":
        return self

    def __exit__(self, *exc) -> None:
        self.close()
