#!/usr/bin/env python3
"""Cargo runner for the Unix CI test lanes."""

import os
import resource
import sys


def capped(limit):
    return 256 if limit == resource.RLIM_INFINITY else min(limit, 256)


package = os.environ["CARGO_PKG_NAME"]
if package == "lingrep-web":
    limits = resource.getrlimit(resource.RLIMIT_NOFILE)
    resource.setrlimit(resource.RLIMIT_NOFILE, tuple(map(capped, limits)))

cli_threads = os.environ.pop("LINGREP_CI_CLI_TEST_THREADS", None)
if cli_threads and package == "lingrep" and os.path.basename(sys.argv[1]).startswith("suite-"):
    os.environ["RUST_TEST_THREADS"] = cli_threads

os.execv(sys.argv[1], sys.argv[1:])
