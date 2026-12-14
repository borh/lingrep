import json
import unittest

from lingrep import read_counts, read_export


def stream(total=3):
    events = [
        ("run", {"mode": "summarize", "requested_top": None}),
        (
            "summary",
            {
                "pattern": "noun",
                "group": {
                    "kind": "key",
                    "fields": [
                        {"kind": "scalar", "name": "text", "value": "猫"},
                        {"kind": "scalar", "name": "upos", "value": "NOUN"},
                    ],
                },
                "count": 3,
            },
        ),
        (
            "complete",
            {
                "coverage": "full",
                "termination": "eof",
                "counters": {"matches_found": total, "records_emitted": 1},
            },
        ),
    ]
    return [
        json.dumps({"schema": "lingrep.query/v2", "type": kind, "data": data})
        for kind, data in events
    ]


class CountTests(unittest.TestCase):
    def test_export_verifies_the_final_event_before_returning_it(self):
        events = list(read_export(stream()))
        self.assertEqual([kind for kind, _ in events], ["run", "summary", "complete"])
        extra = read_export(stream() + stream())
        next(extra)
        next(extra)
        with self.assertRaisesRegex(ValueError, "follows"):
            next(extra)

    def test_declared_key_order_and_expected_schema(self):
        keys = {"noun": ("text", "upos")}
        self.assertEqual(
            list(read_counts(stream(), keys=keys)), [("noun", ("猫", "NOUN"), 3)]
        )
        with self.assertRaisesRegex(ValueError, "unexpected key"):
            list(read_counts(stream(), keys={"noun": ("upos", "text")}))

    def test_exhaustion_checks_the_population(self):
        counts = read_counts(stream(total=4))
        self.assertEqual(next(counts), ("noun", ("猫", "NOUN"), 3))
        with self.assertRaisesRegex(ValueError, "every match"):
            next(counts)
        with self.assertRaisesRegex(ValueError, "complete"):
            list(read_counts(stream()[:-1]))
