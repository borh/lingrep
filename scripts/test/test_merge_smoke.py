import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


GATE = Path(__file__).resolve().parents[1] / "check-merge-smoke.sh"
BROWSER = [
    "browser:--exact frequency_e2e_test::frequency_view_round_trips_its_address_and_keeps_labels_distinct",
    "browser:--exact query_library_e2e_test::query_library_uses_real_indexeddb_and_enhanced_editor",
]
WHEEL = (
    "wheel:run --project python/lingrep --isolated --locked --all-extras --no-editable "
    "python -m unittest "
    "test_bindings.BindingsTest.test_generated_batch_and_projection_matches_equal_single_sentence_results "
    "test_tokenizer_cli.TokenizerCliTest.test_stdin_preserves_sentence_order_and_empty_lines"
)


class MergeSmokeTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.env = dict(os.environ)
        for key in subprocess.check_output(["git", "rev-parse", "--local-env-vars"], text=True).split():
            self.env.pop(key, None)
        self.env["PATH"] = f"{self.root}/bin:{self.env['PATH']}"
        self.env["TEST_SMOKE_LOG"] = str(self.root / "smoke.log")
        self.git("init", "--quiet", "--initial-branch=main", "--template=")
        self.git("config", "user.email", "test@example.test")
        self.git("config", "user.name", "Merge smoke test")
        (self.root / "scripts").mkdir()
        shutil.copy2(GATE, self.root / "scripts" / GATE.name)
        for path, check in (("scripts/run_lingrep_web_layout_e2e.sh", "browser"), ("bin/uv", "wheel")):
            stub = self.root / path
            stub.parent.mkdir(exist_ok=True)
            stub.write_text(
                '#!/usr/bin/env bash\n'
                f'printf "{check}:%s\\n" "$*" >>"$TEST_SMOKE_LOG"\n'
                f'if [[ ${{TEST_SMOKE_FAIL:-}} == {check} ]]; then exit 42; fi\n'
            )
            stub.chmod(0o755)
        self.git("add", ".")
        self.git("commit", "--quiet", "-m", "initial")
        self.git("switch", "--quiet", "-c", "topic")

    def git(self, *args):
        subprocess.run(["git", "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", *args],
                       cwd=self.root, env=self.env, check=True, capture_output=True, text=True)

    def commit_file(self, path):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text("changed\n")
        self.git("add", path)
        self.git("commit", "--quiet", "-m", f"change {path}")

    def run_gate(self, base="main", *, fail=""):
        log = self.root / "smoke.log"
        log.unlink(missing_ok=True)
        result = subprocess.run([self.root / "scripts" / GATE.name, base], cwd=self.root,
                                env=dict(self.env, TEST_SMOKE_FAIL=fail), capture_output=True, text=True)
        calls = log.read_text().splitlines() if log.exists() else []
        return result, calls

    def test_changes_select_the_affected_workflows(self):
        for path, expected in (
            ("docs/testing-guide.md", []),
            ("lingrep-web/src/lib.rs", BROWSER),
            ("python/lingrep/src/lib.rs", [WHEEL]),
            ("lingrep-core/src/lib.rs", [*BROWSER, WHEEL]),
        ):
            with self.subTest(path=path):
                self.git("reset", "--hard", "main")
                self.commit_file(path)
                result, calls = self.run_gate()
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(calls, expected)

    def test_changes_on_the_target_branch_do_not_trigger_a_check(self):
        self.commit_file("docs/testing-guide.md")
        self.git("switch", "--quiet", "main")
        self.commit_file("lingrep-core/src/lib.rs")
        self.git("switch", "--quiet", "topic")
        result, calls = self.run_gate()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, [])

    def test_a_failed_workflow_or_unknown_target_fails_the_gate(self):
        self.commit_file("Cargo.lock")
        for failed, expected in (("browser", BROWSER[:1]), ("wheel", [*BROWSER, WHEEL])):
            with self.subTest(failed=failed):
                result, calls = self.run_gate(fail=failed)
                self.assertEqual(result.returncode, 42, result.stderr)
                self.assertEqual(calls, expected)
        result, calls = self.run_gate("unknown")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(calls, [])
