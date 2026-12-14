#!/usr/bin/env python3
"""Run one trusted SQLite query over complete, scalar-keyed ling summaries."""

from __future__ import annotations

import argparse
import json
import math
import sqlite3
import sys
from contextlib import closing
from pathlib import Path

try:
    from lingrep import read_counts
except ModuleNotFoundError as error:
    if error.name != "lingrep":
        raise
    from export_contract import read_counts

ENCODE = json.JSONEncoder(
    ensure_ascii=False, separators=(",", ":"), allow_nan=False
).encode


def load_counts(db, counts):
    db.execute(
        "CREATE TABLE counts(pattern TEXT, key TEXT, n INTEGER, PRIMARY KEY(pattern,key)) WITHOUT ROWID"
    )
    db.executemany(
        "INSERT INTO counts VALUES (?,?,?)",
        ((pattern, ENCODE(key), n) for pattern, key, n in counts),
    )
    db.create_function("log2", 1, math.log2)
    db.create_function("ln", 1, math.log)
    db.execute("PRAGMA query_only = ON")


def query(db, sql):
    cursor = db.execute(sql)
    if not cursor.description:
        raise ValueError("expected a query returning rows")
    names = [column[0] for column in cursor.description]
    if len(set(names)) != len(names):
        raise ValueError("use unique output column names")
    for row in cursor:
        sys.stdout.write(ENCODE(dict(zip(names, row))) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sql", type=Path)
    args = parser.parse_args()
    try:
        with closing(sqlite3.connect("")) as db:
            load_counts(db, read_counts(sys.stdin))
            query(db, args.sql.read_text(encoding="utf-8"))
    except (OSError, TypeError, ValueError, sqlite3.Error, OverflowError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
