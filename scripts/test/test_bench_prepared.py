import io
import json
import tempfile
import unittest
from pathlib import Path

from scripts import bench_prepared as bench


class PreparedBenchmarkTests(unittest.TestCase):
    def test_balanced_blocks_keep_estimator_arms_in_order(self):
        for order in ("abba", "baab"):
            runs = [
                {"arm": arm, "wall": value}
                for arm, value in zip(order, range(4), strict=True)
            ]
            expected = [i for arm in "ab" for i in range(4) if order[i] == arm]
            self.assertEqual(bench.blocks(runs, "wall"), [expected])

    def test_missing_metadata_or_nonoverlapping_sections_invalidate_the_sample(self):
        def stream(mode, kind, row):
            counters = {
                "sentences_admitted": 2,
                "documents_admitted": 2,
                "matches_found": int(mode != "unique"),
            }
            return io.StringIO(
                json.dumps({"type": kind, "data": row})
                + "\n"
                + json.dumps(
                    {
                        "type": "complete",
                        "data": {"coverage": "full", "counters": counters},
                    }
                )
            )

        for mode, kind, row, message in [
            (
                "unique",
                "metadata_value",
                {"value": "same", "documents_admitted": 2},
                "unique",
            ),
            (
                "repeated",
                "metadata_value",
                {"value": None, "documents_admitted": 2},
                "repeated",
            ),
            ("sections", "section", {"sentences_admitted": 2}, "overlapping"),
        ]:
            with self.subTest(mode=mode), self.assertRaisesRegex(ValueError, message):
                bench.validate(mode, stream(mode, kind, row))

    def test_table_parity_covers_payload_bytes_and_filenames(self):
        with tempfile.TemporaryDirectory() as directory:
            table = Path(directory)
            (table / "header.json").write_text("{}")
            data = table / "values.utf8"
            data.write_text("abc")
            reference = bench.table_snapshot(table)
            data.write_text("xyz")
            self.assertNotEqual(reference, bench.table_snapshot(table))
            data.write_text("abc")
            data.rename(table / "other")
            self.assertNotEqual(reference, bench.table_snapshot(table))
