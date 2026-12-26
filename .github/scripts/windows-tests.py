"""Run the Windows Rust suites with the same user privileges as the IME."""

import ctypes
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import traceback


def test_suites(directory: Path) -> None:
    status = 1
    with (directory / "cargo.log").open("w", encoding="utf-8") as log:
        try:
            if ctypes.windll.shell32.IsUserAnAdmin():
                raise RuntimeError("The test process must run as a basic user")
            os.environ["FLOWER_TEST_SCRATCH"] = str(directory)
            # Popup hit tests use a shared desktop and overlapping coordinates.
            os.environ["RUST_TEST_THREADS"] = "1"
            for args in [
                ["--workspace"],
                [
                    "--lib", "--target", "i686-pc-windows-msvc", "--",
                    "native_tsf_clipboard",
                    "native_host_boundary_writable_acp_keys_and_commit",
                    "native_owned_popup",
                ],
            ]:
                command = ["cargo", "test", "--locked", *args]
                print("Running as Basic User:", *command, file=log, flush=True)
                result = subprocess.run(
                    command,
                    cwd=Path(__file__).resolve().parents[2],
                    stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
                )
                status = result.returncode
                if status:
                    break
        except Exception:
            traceback.print_exc(file=log)
            status = 1
    # Publish a complete result only after the log is flushed.
    pending = directory / "exit.tmp"
    pending.write_text(str(status), encoding="ascii")
    pending.replace(directory / "exit.txt")


def run(directory: Path) -> int:
    # GitHub's Windows runner is elevated. The offline broker deliberately
    # rejects that token. Basic User keeps the account and drops admin rights.
    runas = Path(os.environ["SystemRoot"]) / "System32" / "runas.exe"
    command = subprocess.list2cmdline(
        [sys.executable, str(Path(__file__).resolve()), str(directory)]
    )
    subprocess.run([runas, "/trustlevel:0x20000", command], check=True, timeout=30)
    # runas returns after launch, not on completion of the command.
    log = directory / "cargo.log"
    result = directory / "exit.txt"
    deadline = time.monotonic() + 60
    while not log.exists():
        if time.monotonic() > deadline:
            raise TimeoutError("The basic-user test process did not start")
        time.sleep(0.2)
    deadline = time.monotonic() + 40 * 60
    with log.open("rb") as output:
        while not result.exists():
            sys.stdout.buffer.write(output.read())
            sys.stdout.buffer.flush()
            if time.monotonic() > deadline:
                raise TimeoutError("The Windows Rust test process did not finish")
            time.sleep(1)
        sys.stdout.buffer.write(output.read())
    return int(result.read_text(encoding="ascii"))


if __name__ == "__main__":
    if len(sys.argv) == 2:
        test_suites(Path(sys.argv[1]))
    else:
        with tempfile.TemporaryDirectory(
            prefix="flower-tests-", dir=os.getenv("RUNNER_TEMP")
        ) as tmp:
            sys.exit(run(Path(tmp).resolve()))
