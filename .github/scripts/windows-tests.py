"""Run the Windows Rust tests with a non-elevated token on GitHub's hosted VM."""

import ctypes as c
from ctypes import wintypes as w
from contextlib import ExitStack
import msvcrt
import os
from pathlib import Path
import subprocess
import sys
import tempfile


# Win32 STARTUPINFOW and PROCESS_INFORMATION. The test runner uses only the
# standard streams, not a shell, a second account or an interactive logon.
class StartupInfo(c.Structure):
    _fields_ = [
        ("cb", w.DWORD),
        ("reserved", w.LPWSTR), ("desktop", w.LPWSTR), ("title", w.LPWSTR),
        ("x", w.DWORD), ("y", w.DWORD), ("width", w.DWORD), ("height", w.DWORD),
        ("chars_x", w.DWORD), ("chars_y", w.DWORD), ("fill", w.DWORD),
        ("flags", w.DWORD), ("show", w.WORD), ("reserved_size", w.WORD),
        ("reserved_data", w.LPVOID),
        ("stdin", w.HANDLE), ("stdout", w.HANDLE), ("stderr", w.HANDLE),
    ]


class ProcessInfo(c.Structure):
    _fields_ = [
        ("process", w.HANDLE), ("thread", w.HANDLE),
        ("process_id", w.DWORD), ("thread_id", w.DWORD),
    ]


def checked(api, *args):
    if not api(*args):
        err = c.get_last_error()
        raise OSError(f"{api.__name__}: {c.WinError(err)}")


def run_as_basic_user() -> int:
    # The broker rejects elevated clients. Restrict *our own* token to Basic
    # User and wait on the child handle, including on noninteractive runners.
    adv = c.WinDLL("advapi32", use_last_error=True)
    kernel = c.WinDLL("kernel32", use_last_error=True)
    with ExitStack() as pending:
        level = w.HANDLE()
        token = w.HANDLE()
        # SAFER_SCOPEID_MACHINE, SAFER_LEVELID_NORMALUSER, SAFER_LEVEL_OPEN
        checked(adv.SaferCreateLevel, 1, 0x20000, 1, c.byref(level), None)
        pending.callback(adv.SaferCloseLevel, level)
        checked(adv.SaferComputeTokenFromLevel, level, None, c.byref(token), 0, None)
        pending.callback(kernel.CloseHandle, token)

        # Check the same TokenElevation property as src/ai/ipc.rs before building.
        elevated, size = w.DWORD(), w.DWORD()
        checked(
            adv.GetTokenInformation, token, 20, c.byref(elevated),
            c.sizeof(elevated), c.byref(size),
        )
        if elevated.value:
            raise RuntimeError("Windows returned an elevated token for the test process")

        def inherit(stream):
            fd = os.dup(stream.fileno())
            pending.callback(os.close, fd)
            os.set_inheritable(fd, True)
            return msvcrt.get_osfhandle(fd)

        startup = StartupInfo(cb=c.sizeof(StartupInfo), flags=subprocess.STARTF_USESTDHANDLES)
        startup.stdin = inherit(pending.enter_context(open(os.devnull, "rb")))
        startup.stdout = inherit(sys.stdout)
        startup.stderr = inherit(sys.stderr)
        process = ProcessInfo()
        args = [sys.executable, str(Path(__file__).resolve()), "--tests"]
        command = c.create_unicode_buffer(subprocess.list2cmdline(args))
        checked(
            adv.CreateProcessAsUserW, token, sys.executable, command,
            None, None, True, subprocess.CREATE_NO_WINDOW, None, None,
            c.byref(startup), c.byref(process),
        )
        pending.callback(kernel.CloseHandle, w.HANDLE(process.thread))
        child = w.HANDLE(process.process)
        pending.callback(kernel.CloseHandle, child)
        # The enclosing CI job bounds the wait. No detached test process or
        # sentinel files are needed to relay the result.
        if kernel.WaitForSingleObject(child, w.DWORD(0xFFFFFFFF)) != 0:
            raise c.WinError(c.get_last_error())
        status = w.DWORD()
        checked(kernel.GetExitCodeProcess, child, c.byref(status))
        return status.value


def test_suites() -> int:
    if c.windll.shell32.IsUserAnAdmin():
        raise RuntimeError("The test process must run as a basic user")
    # Create temporary files as the same standard user that opens them.
    with tempfile.TemporaryDirectory(prefix="flower-tests-") as scratch:
        os.environ["FLOWER_TEST_SCRATCH"] = scratch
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
            print("Running as Basic User:", *command, flush=True)
            rc = subprocess.call(command, cwd=Path(__file__).resolve().parents[2])
            if rc:
                return rc
    return 0


if __name__ == "__main__":
    if sys.argv[1:] == ["--tests"] or not c.windll.shell32.IsUserAnAdmin():
        sys.exit(test_suites())
    sys.exit(run_as_basic_user())
