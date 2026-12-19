import importlib.util
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ADAPTER = Path(__file__).resolve().parents[1] / "adapter.py"
DOCUMENT = """# S-ID:example-1
* -1D
+ -1D <NE:PERSON:太郎><節-区切><節-主辞>
太郎 たろう 太郎 名詞 6 人名 5 * 0 * 0 NIL <基本句-主辞>
EOS
# S-ID:example-2
* -1D
+ -1D <rel type="ガ" target="太郎" sid="example-1" id="0"/><節-区切><節-主辞>
来た きた 来る 動詞 2 * 0 カ変動詞 14 タ形 10 NIL
。 。 。 特殊 1 句点 1 * 0 * 0 NIL
EOS
"""


@unittest.skipUnless(importlib.util.find_spec("rhoknp"), "optional rhoknp")
class SpanImportTest(unittest.TestCase):
    def test_imports_entities_and_clauses_into_a_single_stream(self):
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run(
                [sys.executable, str(ADAPTER), "import-knp", "-", "--semantic-spans"],
                input=DOCUMENT.encode(),
                capture_output=True,
                cwd=directory,
                check=True,
            )
            self.assertEqual(list(Path(directory).iterdir()), [])

        spans = [
            json.loads(line.removeprefix("# lingrep_spans = "))
            for line in result.stdout.decode().splitlines()
            if line.startswith("# lingrep_spans = ")
        ]
        self.assertIn(
            {"kind": "ner", "label": "PERSON", "start": 0, "end": 1}, spans[0]
        )
        self.assertIn(
            {
                "kind": "knp.clause",
                "start": 0,
                "end": 2,
                "annotations": {"features": ["節-区切", "節-主辞"]},
            },
            spans[1],
        )

    def test_projects_clause_heads_through_base_phrases_and_preserves_memo(self):
        source = """# S-ID:clause-1
* 1D
+ 1D <節-区切:連体修飾><節-主辞><memo text="係り先"/>
来た きた 来る 動詞 2 * 0 カ変動詞 14 タ形 10 NIL <基本句-主辞>
* -1D
+ -1D <節-区切>
人 ひと 人 名詞 6 普通名詞 1 * 0 * 0 NIL <基本句-主辞>
EOS
"""
        result = subprocess.run(
            [sys.executable, str(ADAPTER), "import-knp", "-", "--semantic-spans"],
            input=source.encode(),
            capture_output=True,
            check=True,
        )
        line = next(
            line
            for line in result.stdout.decode().splitlines()
            if line.startswith("# lingrep_spans = ")
        )
        spans = json.loads(line.removeprefix("# lingrep_spans = "))
        self.assertEqual(spans[2]["annotations"]["memo"], "係り先")
        self.assertEqual(
            spans[4:],
            [
                {
                    "kind": "knp.clause",
                    "start": 0,
                    "end": 1,
                    "head": 0,
                    "governor": 5,
                    "annotations": {
                        "features": ["節-区切:連体修飾", "節-主辞"],
                        "head_source": "declared",
                    },
                },
                {
                    "kind": "knp.clause",
                    "start": 1,
                    "end": 2,
                    "head": 1,
                    "annotations": {"features": ["節-区切"], "head_source": "derived"},
                },
            ],
        )

    def test_imports_the_alt_encoding_written_by_rhoknp(self):
        from rhoknp import Morpheme

        morph = Morpheme.from_jumanpp(
            '北 きた 北 名詞 6 普通名詞 1 * 0 * 0 "代表表記:北/きた"\n'
            "@ 北 ほく 北 接頭辞 13 名詞接頭辞 1 * 0 * 0 NIL"
        )
        result = subprocess.run(
            [sys.executable, str(ADAPTER), "import-knp", "-"],
            input=("* -1D\n+ -1D\n" + morph.to_knp() + "EOS\n").encode(),
            capture_output=True,
            check=True,
        )
        row = next(
            line
            for line in result.stdout.decode().splitlines()
            if line.startswith("1\t")
        )
        fields = row.split("\t")[-1].split("|")
        alternate = next(
            field.removeprefix("knp.alternate=")
            for field in fields
            if field.startswith("knp.alternate=")
        )
        self.assertEqual(json.loads(alternate)["juman.posid"], "13")
        self.assertIn("juman.posid=6", fields)

    def test_keeps_a_case_frame_with_an_unfilled_slot_on_the_predicate(self):
        source = DOCUMENT.replace(
            '<rel type="ガ" target="太郎" sid="example-1" id="0"/>',
            "<述語項構造:来る/くる:動1:ガ/O/太郎/1/0/0;ニ/U/-/-/-/->",
        )
        result = subprocess.run(
            [sys.executable, str(ADAPTER), "import-knp", "-", "--semantic-relations"],
            input=source.encode(),
            capture_output=True,
            check=True,
        )
        lines = result.stdout.decode().splitlines()
        spans = [
            json.loads(line.removeprefix("# lingrep_spans = "))
            for line in lines
            if line.startswith("# lingrep_spans = ")
        ]
        annotations = spans[1][1]["annotations"]
        self.assertEqual(annotations["case_frame"], "来る/くる:動1")
        self.assertEqual(annotations["unfilled_cases"], ["ニ"])
        relations = [
            json.loads(line.removeprefix("# lingrep_relations = "))
            for line in lines
            if line.startswith("# lingrep_relations = ")
        ]
        self.assertEqual(
            [
                (e["label"], e["argument_type"], e.get("optional"))
                for e in relations[1]["edges"]
            ],
            [("ガ", "O", False)],
        )

    def test_relation_records_share_the_corpus_stream(self):
        source = DOCUMENT.replace(
            '<rel type="ガ" target="太郎" sid="example-1" id="0"/>',
            '<rel type="ガ" target="太郎" sid="example-1" id="0"/>'
            '<rel type="ガ２" target="著者"/>'
            '<rel type="ノ" target="来た" sid="" id="0"/>'
            '<rel type="ノ" mode="AND" target="来た" sid="" id="0"/>'
            '<rel type="=" target="太郎" sid="example-1" id="0"/>',
        )
        result = subprocess.run(
            [sys.executable, str(ADAPTER), "import-knp", "-", "--semantic-relations"],
            input=source.encode(),
            capture_output=True,
            check=True,
        )
        records = [
            json.loads(line.removeprefix("# lingrep_relations = "))
            for line in result.stdout.decode().splitlines()
            if line.startswith("# lingrep_relations = ")
        ]
        self.assertEqual(len(records), 2)
        self.assertEqual(records[0]["edges"], [])
        self.assertEqual(len(records[0]["entities"]), 1)
        membership = records[0]["entities"][0]
        self.assertEqual(membership["membership"], "identity")
        self.assertIn(membership, records[1]["entities"])
        edges = {edge["label"]: edge for edge in records[1]["edges"]}
        self.assertEqual(edges["ガ"]["layer"], "pas")
        self.assertEqual(
            edges["ガ"]["target"], {"kind": "span", "sentence": "example-1", "span": 1}
        )
        self.assertEqual(
            edges["ガ２"]["target"], {"kind": "referent", "referent": "著者"}
        )
        bridging = [edge for edge in records[1]["edges"] if edge["layer"] == "bridging"]
        self.assertEqual([edge.get("mode") for edge in bridging], [None, "AND"])
        for edge in bridging:
            self.assertEqual(
                edge["target"], {"kind": "span", "sentence": "example-2", "span": 1}
            )
        self.assertEqual(edges["="]["layer"], "coreference")

    def test_each_knp_document_id_starts_a_document_that_scopes_its_relations(self):
        second = DOCUMENT.split("EOS\n")[1].replace("S-ID:example-2", "S-ID:b-0")
        source = DOCUMENT.replace("example-", "a-") + second.replace("example-", "a-")
        for flags in ([], ["--semantic-spans"], ["--semantic-relations"]):
            with self.subTest(flags=flags):
                result = subprocess.run(
                    [sys.executable, str(ADAPTER), "import-knp", "-", *flags],
                    input=(source + "EOS\n").encode(),
                    capture_output=True,
                    check=False,
                )
                self.assertEqual(result.returncode, 0, result.stderr.decode())
                lines = result.stdout.decode().splitlines()
                self.assertEqual(
                    [
                        line
                        for line in lines
                        if line.startswith(("# newdoc", "# sent_id"))
                    ],
                    [
                        "# newdoc id = a",
                        "# sent_id = a-1",
                        "# sent_id = a-2",
                        "# newdoc id = b",
                        "# sent_id = b-0",
                    ],
                )
        targets = [
            json.loads(line.removeprefix("# lingrep_relations = "))["edges"][0][
                "target"
            ]
            for line in lines
            if line.startswith("# lingrep_relations = ") and '"edges":[{' in line
        ]
        self.assertEqual(
            targets,
            [
                {"kind": "span", "sentence": "a-1", "span": 1},
                {"kind": "unresolved", "reference": "a-1/0"},
            ],
        )

    def test_generates_ids_for_anonymous_sentences_without_resolving_missing_references(
        self,
    ):
        source = (
            DOCUMENT.replace("S-ID:example-1", "S-ID:lingrep-anonymous-1")
            .replace("# S-ID:example-2\n", "")
            .replace(
                '<rel type="ガ" target="太郎" sid="example-1" id="0"/>',
                '<rel type="ガ" target="来た" sid="" id="0"/>'
                '<rel type="ヲ" target="来た" sid="lingrep-anonymous-2" id="0"/>',
            )
        )
        result = subprocess.run(
            [sys.executable, str(ADAPTER), "import-knp", "-", "--semantic-relations"],
            input=source.encode(),
            capture_output=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr.decode())
        lines = result.stdout.decode().splitlines()
        self.assertIn("# sent_id = lingrep-anonymous-1", lines)
        self.assertIn("# sent_id = lingrep-anonymous-2", lines)
        records = [
            json.loads(line.removeprefix("# lingrep_relations = "))
            for line in lines
            if line.startswith("# lingrep_relations = ")
        ]
        targets = {edge["label"]: edge["target"] for edge in records[1]["edges"]}
        self.assertEqual(
            targets["ガ"],
            {"kind": "span", "sentence": "lingrep-anonymous-2", "span": 1},
        )
        self.assertEqual(
            targets["ヲ"], {"kind": "unresolved", "reference": "lingrep-anonymous-2/0"}
        )
