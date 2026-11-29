import base64
import errno
import fcntl
import json
import os
import pty
import selectors
import signal
import struct
import subprocess
import sys
import termios
import time

SIGNAL_MAP = {
    "SIGINT": signal.SIGINT,
    "SIGTERM": signal.SIGTERM,
    "SIGKILL": signal.SIGKILL,
    "SIGHUP": signal.SIGHUP,
    "SIGWINCH": signal.SIGWINCH,
}


def emit(obj):
    sys.stdout.write(json.dumps(obj, separators=(",", ":")) + "\n")
    sys.stdout.flush()


def set_winsize(fd, rows, cols):
    packed = struct.pack("HHHH", int(rows), int(cols), 0, 0)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, packed)


def write_all_nonblocking(fd, data):
    view = memoryview(data)
    offset = 0
    deadline = time.monotonic() + 5.0
    while offset < len(view):
        try:
            written = os.write(fd, view[offset:])
            offset += written
        except BlockingIOError:
            if time.monotonic() > deadline:
                raise TimeoutError("Timed out writing to PTY master")
            time.sleep(0.005)


def main():
    sel = selectors.DefaultSelector()
    stdin_fd = sys.stdin.fileno()
    os.set_blocking(stdin_fd, False)
    sel.register(stdin_fd, selectors.EVENT_READ, data="stdin")

    stdin_buf = bytearray()
    stdin_eof = False
    master_fd = None
    child = None
    exit_emitted = False

    def cleanup_master():
        nonlocal master_fd
        if master_fd is not None:
            try:
                sel.unregister(master_fd)
            except (KeyError, ValueError):
                pass
            try:
                os.close(master_fd)
            except OSError:
                pass
            master_fd = None

    def emit_exit_if_done(wait_timeout=0.0):
        nonlocal exit_emitted
        if child is None or exit_emitted:
            return False
        rc = child.poll()
        if rc is None and wait_timeout > 0:
            try:
                rc = child.wait(timeout=wait_timeout)
            except subprocess.TimeoutExpired:
                return False
        if rc is None:
            return False
        exit_emitted = True
        code = rc if rc >= 0 else None
        sig = -rc if rc < 0 else None
        emit({"event": "exit", "code": code, "signal": sig})
        return True

    def drain_master():
        nonlocal master_fd
        if master_fd is None:
            return False
        closed = False
        while True:
            try:
                chunk = os.read(master_fd, 65536)
            except BlockingIOError:
                break
            except OSError as err:
                if err.errno in (errno.EIO, errno.EBADF):
                    closed = True
                    break
                raise
            if not chunk:
                closed = True
                break
            emit(
                {
                    "event": "data",
                    "data_b64": base64.b64encode(chunk).decode("ascii"),
                }
            )
        if closed:
            cleanup_master()
            emit_exit_if_done(wait_timeout=2.0)
        return closed

    def terminate_child(timeout_ms=3000):
        if child is None:
            return
        if child.poll() is None:
            try:
                os.killpg(child.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            deadline = time.monotonic() + (timeout_ms / 1000.0)
            while child.poll() is None and time.monotonic() < deadline:
                drain_master()
                time.sleep(0.02)
            if child.poll() is None:
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                try:
                    child.wait(timeout=2.0)
                except subprocess.TimeoutExpired:
                    pass
        drain_master()
        cleanup_master()
        emit_exit_if_done(wait_timeout=1.0)

    def handle_command(cmd):
        nonlocal master_fd, child, exit_emitted
        action = cmd.get("cmd")
        if action == "spawn":
            if child is not None:
                emit({"event": "error", "message": "PTY child already spawned"})
                return
            argv = cmd["argv"]
            cwd = cmd.get("cwd") or None
            env = cmd["env"] if "env" in cmd and cmd["env"] is not None else None
            rows = int(cmd.get("rows", 32))
            cols = int(cmd.get("cols", 100))

            m_fd, s_fd = pty.openpty()
            set_winsize(s_fd, rows, cols)
            try:
                child = subprocess.Popen(
                    argv,
                    cwd=cwd,
                    env=env,
                    stdin=s_fd,
                    stdout=s_fd,
                    stderr=s_fd,
                    start_new_session=True,
                    close_fds=True,
                )
            except BaseException:
                os.close(s_fd)
                os.close(m_fd)
                raise
            os.close(s_fd)
            os.set_blocking(m_fd, False)
            master_fd = m_fd
            exit_emitted = False
            sel.register(master_fd, selectors.EVENT_READ, data="master")
            emit({"event": "spawned", "pid": child.pid})

        elif action == "write":
            if master_fd is None:
                emit({"event": "error", "message": "PTY master is closed"})
                return
            payload = base64.b64decode(cmd["data_b64"])
            write_all_nonblocking(master_fd, payload)

        elif action == "resize":
            if master_fd is not None:
                rows = int(cmd["rows"])
                cols = int(cmd["cols"])
                set_winsize(master_fd, rows, cols)
                if child is not None and child.poll() is None:
                    try:
                        os.killpg(child.pid, signal.SIGWINCH)
                    except ProcessLookupError:
                        pass

        elif action == "signal":
            if child is not None and child.poll() is None:
                sig_name = cmd.get("sig", "SIGTERM")
                sig_num = SIGNAL_MAP.get(sig_name)
                if sig_num is None:
                    emit({"event": "error", "message": f"Unknown signal: {sig_name}"})
                    return
                try:
                    os.killpg(child.pid, sig_num)
                except ProcessLookupError:
                    pass

        elif action == "close":
            timeout_ms = int(cmd.get("timeout_ms", 3000))
            terminate_child(timeout_ms)
            emit({"event": "closed"})
            raise SystemExit(0)

        else:
            emit({"event": "error", "message": f"Unknown command: {action}"})

    try:
        while True:
            timeout = 0.05 if child is not None and not exit_emitted else None
            events = sel.select(timeout=timeout)
            for key, _ in events:
                if key.data == "stdin":
                    while True:
                        try:
                            chunk = os.read(stdin_fd, 65536)
                        except BlockingIOError:
                            break
                        if not chunk:
                            stdin_eof = True
                            try:
                                sel.unregister(stdin_fd)
                            except (KeyError, ValueError):
                                pass
                            break
                        stdin_buf.extend(chunk)
                        while True:
                            nl = stdin_buf.find(b"\n")
                            if nl == -1:
                                break
                            raw_line = bytes(stdin_buf[:nl]).decode("utf-8").strip()
                            del stdin_buf[: nl + 1]
                            if raw_line:
                                handle_command(json.loads(raw_line))
                elif key.data == "master":
                    drain_master()

            if child is not None and not exit_emitted and child.poll() is not None:
                drain_master()
                emit_exit_if_done(wait_timeout=0.1)

            if stdin_eof:
                terminate_child(1500)
                break
    except SystemExit:
        raise
    except BaseException as exc:
        emit({"event": "error", "message": str(exc)})
        terminate_child(1000)
        sys.exit(1)
    finally:
        sel.close()


if __name__ == "__main__":
    main()
