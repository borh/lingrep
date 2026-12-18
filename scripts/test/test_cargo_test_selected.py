import json
import os
import select
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


RUNNER = Path(__file__).resolve().parents[1] / "cargo-test-selected.py"


class SelectedCargoTests(unittest.TestCase):
    def test_screen_runner_requires_each_core_selection(self):
        publication = "fsm::compiler::published_baseline::repository_catalog_published_records"
        with tempfile.TemporaryDirectory() as temporary:
            binary = Path(temporary) / "test-binary"
            binary.write_text(
                f"#!{sys.executable}\n"
                "import json, os, sys\n"
                "args = sys.argv[1:]\n"
                "print(json.dumps(args))\n"
                "passed = int(os.environ['EMPTY_FILTER'] not in args)\n"
                "print(f'test result: ok. {passed} passed;')\n"
            )
            binary.chmod(0o755)
            instrumentation_args = ["--quiet", "::instrumentation_"]
            publication_args = ["--quiet", publication, "--exact"]
            for package, empty_filter, status, arguments in [
                ("lingrep-perf", "", 0, [["--quiet"]]),
                ("lingrep-core", "", 0, [instrumentation_args, publication_args]),
                ("lingrep-core", "::instrumentation_", 1, [instrumentation_args]),
                ("lingrep-core", publication, 1, [instrumentation_args, publication_args]),
            ]:
                with self.subTest(package=package, empty_filter=empty_filter):
                    result = subprocess.run(
                        [sys.executable, str(RUNNER), "--screen", str(binary), "--quiet"],
                        env=os.environ | {"CARGO_PKG_NAME": package, "EMPTY_FILTER": empty_filter},
                        capture_output=True,
                        text=True,
                    )
                    self.assertEqual(result.returncode, status, result.stdout + result.stderr)
                    self.assertEqual(
                        [json.loads(line) for line in result.stdout.splitlines() if line.startswith("[")],
                        arguments,
                    )

    def test_selected_tests_must_execute_and_failures_preserve_the_cargo_status(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "src").mkdir()
            (root / "Cargo.toml").write_text(
                '[package]\nname="selection-fixture"\nversion="0.0.0"\nedition="2024"\n'
            )
            (root / "src/lib.rs").write_text(
                '#[test] fn selected() {}\n'
                '#[test] fn another() {}\n'
                '#[test] #[ignore] fn opt_in() {}\n'
                '#[test] fn failing() { panic!("fixture failure"); }\n'
            )
            (root / "tests").mkdir()
            (root / "tests/empty.rs").touch()
            runner = 'target."cfg(all())".runner=' + json.dumps([str(RUNNER), "--each"])
            for label, arguments, expected in [
                ("both filters", ["--config", runner, "--", "select", "anoth"], 0),
                ("stale filter", ["--config", runner, "--", "select", "gone"], 1),
                ("all named cases", ["--", "--exact", "selected", "another"], 0),
                ("one stale case", ["--", "--exact", "selected", "gone"], 1),
                ("exact last", ["--", "selected", "gone", "--exact"], 1),
                ("trailing flag", ["--", "--exact", "selected", "gone", "--nocapture"], 1),
                ("option value", ["--", "--exact", "--color", "never", "selected", "gone"], 1),
                ("substring", ["select"], 0),
                ("exact", ["--", "selected", "--exact"], 0),
                ("colored summary", ["--", "selected", "--exact", "--color", "always"], 0),
                ("empty sibling target", ["--tests", "selected"], 0),
                ("stale exact filter", ["--", "deleted", "--exact"], 1),
                ("ignored without opt in", ["opt_in"], 1),
                ("ignored with opt in", ["--", "opt_in", "--ignored", "--exact"], 0),
                ("failed test", ["failing"], 101),
                ("listing only", ["--", "--list"], 1),
            ]:
                with self.subTest(label=label):
                    result = subprocess.run(
                        [sys.executable, str(RUNNER), "--lib", "--quiet", *arguments],
                        cwd=root,
                        env=os.environ | {"CARGO_TARGET_DIR": str(root / "target")},
                        capture_output=True,
                        text=True,
                    )
                    self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
                    if expected == 1:
                        self.assertIn("tests executed", result.stdout + result.stderr)
                    elif expected == 101:
                        self.assertIn("fixture failure", result.stdout + result.stderr)
                        self.assertNotIn("no tests executed", result.stdout + result.stderr)

    def test_terminal_colored_summaries_count_as_executed_tests(self):
        for label, summary in [
            ("terminfo sgr0", r"test result: \x1b[32mok\x1b(B\x1b[m. 1 passed;"),
            ("shift in after reset", r"test result: \x1b[32mok\x1b[m\x0f. 1 passed;"),
            ("plain reset", r"test result: \x1b[32mok\x1b[0m. 1 passed;"),
        ]:
            with self.subTest(label=label), tempfile.TemporaryDirectory() as temporary:
                cargo = Path(temporary) / "cargo"
                cargo.write_text(f"#!{sys.executable}\nprint('{summary}')\n")
                cargo.chmod(0o755)
                result = subprocess.run(
                    [sys.executable, str(RUNNER), "selected"],
                    env=os.environ | {"PATH": temporary + os.pathsep + os.environ["PATH"]},
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertNotIn("no tests executed", result.stderr)

    def test_flushed_progress_is_visible_before_the_child_finishes(self):
        with tempfile.TemporaryDirectory() as temporary:
            cargo = Path(temporary) / "cargo"
            cargo.write_text(
                f"#!{sys.executable}\n"
                "import sys\n"
                "print('started', end='', flush=True)\n"
                "sys.stdin.readline()\n"
                "print('\\ntest result: ok. 1 passed; 0 failed; 0 ignored;')\n"
            )
            cargo.chmod(0o755)
            with subprocess.Popen(
                [sys.executable, str(RUNNER), "selected"],
                env=os.environ | {"PATH": temporary + os.pathsep + os.environ["PATH"]},
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            ) as process:
                try:
                    readable, _, _ = select.select([process.stdout], [], [], 5)
                    self.assertTrue(readable, "flushed progress was withheld")
                    self.assertEqual(process.stdout.read(7), b"started")
                finally:
                    output, _ = process.communicate(input=b"\n", timeout=5)
                self.assertEqual(process.returncode, 0, output)


if __name__ == "__main__":
    unittest.main()
