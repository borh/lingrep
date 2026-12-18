#!/usr/bin/env python3

import os
import re
import shlex
import subprocess
import sys


SUMMARY = re.compile(rb"^test result: ok\. (\d+) passed;")
# Some terminfo entries append Shift In to the color reset around "ok".
ESCAPE = re.compile(rb"\x1b(?:\[[0-?]*[ -/]*[@-~]|[()][0-~])\x0f?")


def passed_count(line):
    summary = SUMMARY.match(ESCAPE.sub(b"", line))
    return int(summary.group(1)) if summary else 0


def run_selected(command):
    passed = 0
    pending = b""
    with subprocess.Popen(
        command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    ) as process:
        for chunk in iter(lambda: process.stdout.read1(8192), b""):
            sys.stdout.buffer.write(chunk)
            sys.stdout.buffer.flush()
            *lines, pending = (pending + chunk).split(b"\n")
            passed += sum(passed_count(line) for line in lines)
        passed += passed_count(pending)
        status = process.wait()
    if status:
        return status if status > 0 else 128 - status
    if passed == 0:
        print(f"no tests executed: {shlex.join(command)}", file=sys.stderr)
        return 1
    if "--" in command and "--exact" in command:
        args = iter(command[command.index("--") + 1:])
        names = []
        for arg in args:
            if arg in ("--color", "--format", "--test-threads", "--skip", "--logfile", "-Z"):
                next(args, None)
            elif not arg.startswith("-"):
                names.append(arg)
        if names and passed != len(names):
            print(f"{passed} tests executed, expected {len(names)}: {shlex.join(command)}", file=sys.stderr)
            return 1
    return 0


def main():
    mode = sys.argv[1:2]
    if mode == ["--each"]:
        binary, *filters = sys.argv[2:]
        commands = [[binary, "--quiet", name] for name in filters if name != "--quiet"]
        if not commands:
            sys.exit("--each requires at least one filter")
    elif mode == ["--screen"]:
        command = sys.argv[2:]
        if os.environ["CARGO_PKG_NAME"] != "lingrep-core":
            os.execv(command[0], command)
        commands = [
            [*command, "::instrumentation_"],
            [*command, "fsm::compiler::published_baseline::repository_catalog_published_records", "--exact"],
        ]
    else:
        commands = [["cargo", "test", *sys.argv[1:]]]
    for command in commands:
        if status := run_selected(command):
            return status
    return 0


if __name__ == "__main__":
    sys.exit(main())
