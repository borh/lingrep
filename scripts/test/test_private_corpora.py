import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


GUARD = Path(__file__).resolve().parents[1] / "check-private-corpora.py"


class PrivateCorpusGuard(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.git("init", "-q")
        self.git("config", "user.email", "fixture@example.invalid")
        self.git("config", "user.name", "Corpus guard fixture")
        self.git("config", "core.hooksPath", str(self.root / "hooks"))

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, text=True).strip()

    def stage(self, name, text="authored fixture\n"):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        self.git("add", "-f", "--", name)

    def guard(self, *args, stdin=""):
        return subprocess.run([sys.executable, str(GUARD), *args], cwd=self.root,
                              text=True, input=stdin, capture_output=True)

    def commit(self):
        self.git("commit", "-qm", "Fixture")
        return self.git("rev-parse", "HEAD")

    def test_index_allows_authored_fixtures_and_blocks_local_inputs_and_outputs(self):
        self.stage("tests/fixtures/utterance.conllu")
        self.stage("lingrep-corpus/tests/fixtures/durability/g3-a1/tokens.v1.zst")
        self.assertEqual(self.guard().returncode, 0)
        blocked = [
            "data/local-corpora/renamed.md",
            "external/DOC/Joined_info.txt",
            "external/C-XML/FIXED/PN.zip",
            "snapshots/output.lingtable/manifest.json",
            "snapshots/output.reading/heavy.bin",
            "snapshots/output.lingmatches",
            "notes/01234.md.old",
            "data-archive/test-corpus.jsonl",
            "public-treebank.conllu",
        ]
        for path in blocked:
            self.stage(path)
        self.stage("tests/fixtures/renamed.jsonl", json.dumps({
            "title": "authored guard record",
            "genre": ["科学技術論文"],
            "sentences": ["unprinted corpus marker"],
        }) + "\n")
        checked = self.guard()
        self.assertEqual(checked.returncode, 1)
        for path in [*blocked, "tests/fixtures/renamed.jsonl"]:
            self.assertIn(path, checked.stderr)
        self.assertNotIn("unprinted corpus marker", checked.stderr)

    def test_push_blocks_private_payload_deleted_by_another_outgoing_commit(self):
        self.stage("README.md")
        base = self.commit()
        self.stage("data/local-corpora/private.md")
        self.commit()
        self.git("rm", "-q", "data/local-corpora/private.md")
        tip = self.commit()
        self.assertEqual(self.guard().returncode, 0)
        for remote in (base, "0" * len(base)):
            checked = self.guard("--push", stdin=f"HEAD {tip} refs/heads/main {remote}\n")
            self.assertEqual(checked.returncode, 1)
            self.assertIn("data/local-corpora/private.md", checked.stderr)

    def test_local_blob_fingerprint_blocks_a_renamed_copy(self):
        self.stage("examples/renamed.bin")
        oid = self.git("rev-parse", ":examples/renamed.bin")
        hooks = self.root / "hooks"
        hooks.mkdir()
        (hooks / "corpus-private-blobs").write_text(f"{oid}\n")
        checked = self.guard()
        self.assertEqual(checked.returncode, 1)
        self.assertIn("examples/renamed.bin", checked.stderr)


if __name__ == "__main__":
    unittest.main()
