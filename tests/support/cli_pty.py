"""Drive the selected CLI binary through a real PTY using only stdlib."""

import errno
import fcntl
import os
import pty
import re
import select
import signal
import struct
import sys
import termios
import time

# argv: url key send [ENV=VAL ...] /absolute/path/to/binary [args ...]
url, key, send = sys.argv[1:4]
env = {**os.environ, "PROWLARR_URL": url, "PROWLARR_API_KEY": key,
       "TERM": "dumb", "COLUMNS": "200"}
rest = sys.argv[4:]
while rest and "=" in rest[0] and not rest[0].startswith("/"):
    name, _, value = rest.pop(0).partition("=")
    env[name] = value

# For the line-editor probe, wait until the actual prompts are displayed
# before typing, so the editor sees the keys in its own terminal mode. The
# ordinary cases retain the oracle's prequeued replies.
editing = env.pop("PTY_EDIT_SELECTION", "") == "1"
steps = [(b"Enter or q exits):", send.encode()), (b"[n]o:", b"yn\x1b[D\x1b[3~\n")] if editing else []
csi = re.compile(rb"\x1b\[[0-?]*[ -/]*[@-~]")

pid, fd = pty.fork()
if pid == 0:
    # Set the slave size before exec: the renderer must never observe 0x0.
    fcntl.ioctl(1, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 200, 0, 0))
    os.execve(rest[0], rest, env)

out = bytearray()
deadline = time.monotonic() + 25
try:
    if not editing:
        os.write(fd, send.encode())
    while True:
        remaining = max(0, deadline - time.monotonic())
        ready, _, _ = select.select([fd], [], [], remaining)
        if not ready:
            raise TimeoutError("CLI did not close its PTY before the deadline")
        try:
            chunk = os.read(fd, 4096)
        except OSError as exc:
            if exc.errno != errno.EIO:  # Linux's PTY EOF
                raise
            break
        if not chunk:
            break
        out.extend(chunk)
        if steps and steps[0][0] in csi.sub(b"", out):
            _, reply = steps.pop(0)
            os.write(fd, reply)
    if steps:
        raise RuntimeError("CLI exited before the expected editing/confirmation prompt")
except BaseException:
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    raise
finally:
    os.close(fd)
    _, status = os.waitpid(pid, 0)
    sys.stdout.write(out.decode(errors="replace"))
    sys.stderr.write(f"EXIT={os.waitstatus_to_exitcode(status)}\n")
