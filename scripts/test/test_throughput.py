import importlib.util
from pathlib import Path
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "throughput.py"
spec = importlib.util.spec_from_file_location("throughput", SCRIPT)
throughput = importlib.util.module_from_spec(spec)
spec.loader.exec_module(throughput)

MANIFEST = {"template": "summarize", "corpus": "a.lingcorpus", "git_revision": "abc",
            "cpu": 2, "governor": "performance", "runs": 5}


def row(catalog, tokens_per_second):
    return {"catalog": catalog, "tokens_per_second": tokens_per_second,
            "bar": throughput.bar_met(tokens_per_second), "wall_seconds": 0.5, "wall_min": 0.4,
            "wall_max": 0.6, "max_rss_kib": 2048, "stable_output": True}


class BarTests(unittest.TestCase):
    def test_a_rate_meets_the_highest_bar_it_exceeds(self):
        for rate, bar in ((1_500_000, "below minimum"), (1_500_001, "minimum"),
                          (3_000_001, "target"), (6_000_001, "excellent")):
            self.assertEqual(throughput.bar_met(rate), bar, rate)


class MeasureTests(unittest.TestCase):
    def test_a_rejected_catalog_is_skipped_with_the_first_error_line(self):
        argv = [sys.executable, "-c", "import sys; sys.stderr.write('error[x]: no\\nmore\\n'); sys.exit(2)"]
        with tempfile.TemporaryDirectory() as scratch:
            self.assertEqual(throughput.measure(argv, 2, scratch), {"skipped": "error[x]: no"})

    def test_a_json_diagnostic_is_skipped_with_its_message(self):
        argv = [sys.executable, "-c",
                "import sys; sys.stderr.write('{\"data\":{\"message\":\"no dep.head\"}}\\n'); sys.exit(2)"]
        with tempfile.TemporaryDirectory() as scratch:
            self.assertEqual(throughput.measure(argv, 2, scratch), {"skipped": "no dep.head"})

    def test_a_failed_worker_stops_the_sweep(self):
        argv = [sys.executable, "-c", "raise SystemExit(1)"]
        with tempfile.TemporaryDirectory() as scratch, self.assertRaisesRegex(SystemExit, "status 1"):
            throughput.measure(argv, 1, scratch)

    def test_scanned_tokens_come_from_the_completion_record(self):
        record = ('{"schema":"lingrep.query/v2","type":"complete",'
                  '"data":{"counters":{"tokens_scanned":7}}}')
        argv = [sys.executable, "-c", f"print('{record}')"]
        with tempfile.TemporaryDirectory() as scratch:
            result = throughput.measure(argv, 2, scratch)
        self.assertEqual(result["tokens"], 7)
        self.assertTrue(result["stable_output"])


class RenderTests(unittest.TestCase):
    def test_the_slowest_catalog_is_listed_first_and_skips_follow(self):
        report = throughput.render(
            [row("fast.lx", 7_000_000), row("slow.lx", 1_000_000),
             {"catalog": "dep.lx", "skipped": "error[x]: no"}], MANIFEST)
        self.assertLess(report.index("slow.lx"), report.index("fast.lx"))
        self.assertIn("| `slow.lx` | 1,000,000 | 0.500 s (0.400–0.600) | 2 MiB | below minimum |", report)
        self.assertIn("- `dep.lx`: error[x]: no", report)


if __name__ == "__main__":
    unittest.main()
