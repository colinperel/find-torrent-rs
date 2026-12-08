"""Invoke the CLI with a dead output stream, with no scheduling race."""

import os
import subprocess
import sys

stream, *command = sys.argv[1:]
reader, writer = os.pipe()
os.close(reader)
try:
    result = subprocess.run(
        command, stdin=subprocess.DEVNULL,
        stdout=writer if stream == "stdout" else subprocess.DEVNULL,
        stderr=writer if stream == "stderr" else None,
        check=False,
    )
finally:
    os.close(writer)
sys.exit(result.returncode if result.returncode >= 0 else 128 - result.returncode)
