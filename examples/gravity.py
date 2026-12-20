#!/usr/bin/env python3
"""Compute lexical gravity from gravity.lx summaries or the union of match spans."""

from __future__ import annotations

import argparse
import sqlite3
import sys
from collections import Counter
from contextlib import closing
from itertools import groupby, pairwise
from pathlib import Path

from aggregate import load_counts, query, read_counts

KEYS = {"pair": ("$l.text", "$r.text"), "word": ("text",)}


def match_counts(rows):
    words = Counter()
    pairs = Counter()
    previous = -1
    for ordinal, matches in groupby(
        rows, lambda row: row.get("corpus_sentence_ordinal")
    ):
        if type(ordinal) is not int or ordinal <= previous:
            raise ValueError("expected matches in increasing sentence order")
        previous = ordinal
        tokens = {}
        for match in matches:
            if not isinstance(match.get("tokens"), list):
                raise TypeError("match is missing tokens")
            for token in match["tokens"]:
                if (
                    not isinstance(token, dict)
                    or type(token.get("index")) is not int
                    or token["index"] < 0
                ):
                    raise ValueError("expected a nonnegative token index")
                attrs = token.get("attributes")
                if not isinstance(attrs, dict) or not isinstance(
                    attrs.get("text"), str
                ):
                    raise TypeError("expected token text")
                if tokens.setdefault(token["index"], attrs["text"]) != attrs["text"]:
                    raise ValueError(
                        "overlapping match evidence has conflicting token text"
                    )
        sentence = [tokens[i] for i in sorted(tokens)]
        words.update(sentence)
        pairs.update(pairwise(sentence))
    for word, n in words.items():
        yield "word", (word,), n
    for pair, n in pairs.items():
        yield "pair", pair, n


def check_endpoints(db):
    for position in (0, 1):
        invalid = db.execute(
            """
            SELECT 1 FROM counts AS p
            LEFT JOIN counts AS w ON w.pattern = 'word'
                AND w.key = json_array(json_extract(p.key, ?))
            WHERE p.pattern = 'pair'
            GROUP BY w.key HAVING w.key IS NULL OR sum(p.n) > w.n LIMIT 1
        """,
            (f"$[{position}]",),
        ).fetchone()
        if invalid:
            raise ValueError("pair endpoints exceed word frequencies")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.parse_args()
    try:
        counts = read_counts(sys.stdin, keys=KEYS, matches=match_counts)
        with closing(sqlite3.connect("")) as db:
            load_counts(db, counts)
            check_endpoints(db)
            query(db, Path(__file__).with_suffix(".sql").read_text(encoding="utf-8"))
    except (OSError, TypeError, ValueError, sqlite3.Error, OverflowError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
