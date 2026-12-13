import importlib.util
import json
import os
import shutil
import tempfile
import unittest
from pathlib import Path

from lingrep.observations import (
    Address,
    Alignment,
    Annotation,
    Identity,
    join_annotations,
    observations,
    record_batches,
)

from lingrep import Ling, require_complete

HAS_ARROW = importlib.util.find_spec("pyarrow") is not None
HAS_LING = bool(os.environ.get("LINGREP_BIN") or shutil.which("ling"))


class ObservationTests(unittest.TestCase):
    def setUp(self):
        self.identity = Identity("source", "analysis")
        self.left = Address(self.identity, 0, 0, 1)
        self.right = Address(self.identity, 0, 1, 2)

    def test_coordinate_checks(self):
        row = {
            "analysis_identity": "analysis",
            "source_identity": "source",
            "corpus_sentence_ordinal": 0,
            "span": {"start": 0, "end": 1},
            "sequence": 7,
            "definition": "u",
        }
        self.assertEqual(self.identity.address(row), self.identity.token(0, 0))
        self.assertEqual(self.identity.occurrence(row, {"run_id": "one"}), (self.left, "one", 7))
        with self.assertRaises(ValueError):
            self.identity.address(dict(row, analysis_identity="other"))
        with self.assertRaises(ValueError):
            list(observations([row, dict(row, analysis_identity="other")], "u", ["x"]))

    def test_population_checks(self):
        full = {"coverage": "full", "termination": "eof"}
        require_complete({}, full)
        for run, end in [
            ({}, None),
            ({"sample": {}}, full),
            ({}, dict(full, retained_matches={})),
            ({}, dict(full, coverage="prefix")),
            ({}, dict(full, termination="limit")),
        ]:
            with self.assertRaises(ValueError):
                require_complete(run, end)

    def test_same_realization_joins_and_alignment(self):
        target = Identity("source", "other")
        alignment = Alignment(self.identity, target, 0, ["東京都", "に"], ["東京", "都", "に"])
        self.assertEqual(alignment.project(self.left), Address(target, 0, 0, 2))
        with self.assertRaises(ValueError):
            alignment.reverse().project(Address(target, 0, 0, 1))
        with self.assertRaises(ValueError):
            Alignment(self.identity, target, 0, ["東京"], ["大阪"])
        with self.assertRaises(ValueError):
            alignment.project(Address(target, 0, 0, 1))
        with self.assertRaises(ValueError):
            Alignment(self.identity, Identity("other", "x"), 0, ["A"], ["A"])

    def test_annotations(self):
        values = [
            Annotation(self.left, "sense", "city"),
            Annotation(self.left, "confidence", 0.9),
            Annotation(self.left, "peer", "related", self.right),
        ]
        copied = [Annotation.from_dict(json.loads(json.dumps(x.as_dict()))) for x in values]
        self.assertEqual(
            list(join_annotations([self.left, self.right], copied, self.identity)),
            [(self.left, values), (self.right, [])],
        )
        with self.assertRaises(ValueError):
            list(join_annotations([self.left], copied, Identity("source", "wrong")))
        with self.assertRaises(ValueError):
            Annotation(self.left, "bad", float("nan"))

    def test_observation_rows(self):
        def row(name, start, end):
            return {
                "definition": name,
                "pattern": name,
                "corpus_sentence_ordinal": 0,
                "document_ordinal": 0,
                "document_sentence_ordinal": 0,
                "span": {"start": start, "end": end},
            }

        rows = [
            row("u", 0, 2),
            row("u", 0, 2),
            row("x", 0, 1),
            row("x", 0, 1),
            row("x", 1, 2),
            row("u", 2, 4),
        ]
        units = list(observations(rows, "u", ["x", "y"]))
        self.assertEqual([u["counts"] for u in units], [{"x": 2, "y": 0}, {"x": 0, "y": 0}])
        if not HAS_ARROW:
            return
        batches = list(record_batches(units, batch_size=1, features=["x", "y"]))
        self.assertEqual(batches[0].schema, batches[1].schema)
        self.assertEqual(batches[0].to_pylist()[0]["count.x"], 2)

    @unittest.skipUnless(HAS_LING and HAS_ARROW, "requires ling and PyArrow")
    def test_cli_search(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "in.conllu"
            src.write_text(
                "# text = A B C\n1\tA\tA\tNOUN\t_\t_\t0\troot\t_\t_\n2\tB\tB\tNOUN\t_\t_\t1\tdep\t_\t_\n3\tC\tC\tNOUN\t_\t_\t2\tdep\t_\t_\n\n"
            )
            catalog = Path(tmp) / "query.lx"
            catalog.write_text("u := [] []. x := A | A B. y := C.")
            from lingrep import Query

            ling = Ling(os.environ.get("LINGREP_BIN", "ling"))
            with ling.search(
                Query.from_file(catalog),
                path=src,
                candidates=True,
                witnesses=True,
                evidence=True,
                opportunities=("x", "u"),
            ) as results:
                rows = list(results)
                self.assertEqual(results.completion["opportunities"]["hits"], 1)
                self.assertEqual(len([r for r in rows if r["definition"] == "x"]), 2)
                self.assertTrue(any(r.get("witnesses") for r in rows))
                self.assertTrue(all("evidence" in r for r in rows))
                self.assertEqual(sum(b.num_rows for b in record_batches(rows, batch_size=2)), len(rows))
            with ling.search(Query.from_file(catalog), path=src) as results:
                units = list(results.observations("u", ["x", "y"]))
                self.assertEqual([u["counts"] for u in units], [{"x": 1, "y": 0}, {"x": 0, "y": 1}])
                self.assertTrue(results.identity.analysis)
            with ling.search(Query.from_file(catalog), path=src, derivations=True) as results:
                rows = list(results)
                self.assertTrue(any(r.get("witnesses") for r in rows))
                results.require_complete()
            with ling.search(Query.from_file(catalog), path=src) as results, self.assertRaises(ValueError):
                next(results.observations("u", ["typo"]))

    @unittest.skipUnless(HAS_LING, "requires ling")
    def test_annotation_reimport_and_command(self):
        import subprocess
        import sys

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "source.conllu"
            src.write_text(
                "# sent_id = demo\n# text = A B\n1\tA\tA\tNOUN\t_\t_\t0\troot\t_\t_\n2\tB\tB\tNOUN\t_\t_\t1\tdep\t_\t_\n"
            )
            corpus = root / "corpus"
            exe = os.environ.get("LINGREP_BIN", "ling")
            subprocess.run(
                [exe, "corpus", "build", "--output", corpus, src], check=True, capture_output=True
            )
            ling = Ling(exe)
            with ling.search("[].", corpus=corpus) as results:
                a, b = list(results)
                identity = results.identity
            left, right = identity.address(a), identity.address(b)
            if HAS_ARROW:
                with ling.search("[].", corpus=corpus) as results:
                    batches = list(results.record_batches(batch_size=1))
                    self.assertEqual(len(batches), 2)
                    self.assertEqual(batches[0].to_pylist()[0]["analysis_identity"], identity.analysis)
                    results.require_complete()
            annotated = root / "annotated.conllu"
            labels = [
                Annotation(left, "ner", "PERSON"),
                Annotation(left, "confidence", 0.8),
                Annotation(left, "pas", "obj", right),
            ]
            annotated.write_text("".join(ling.annotated_conllu(corpus, labels)))
            bad = Annotation(self.left, "ner", "PERSON")
            with self.assertRaises(ValueError):
                list(ling.annotated_conllu(corpus, [bad]))
            target = root / "target"
            subprocess.run([exe, "corpus", "build", "--output", target, annotated], check=True)
            catalog = root / "check.lx"
            catalog.write_text(
                'within_span: {kind: "ner", label: "PERSON", position: "whole"}\n'
                "person := [].\nunit := [].\n"
                'within_span: {kind: "confidence", label: "0.8", position: "whole"}\n'
                "score := [].\n"
                'rel := (?<p> []) where relation(pas, $p.whole -["obj"]-> _).'
            )
            from lingrep import Query

            with ling.search(Query.from_file(catalog), corpus=target) as results:
                self.assertEqual(
                    [r["definition"] for r in results if r["definition"] != "unit"], ["person", "rel", "score"]
                )
            stream = subprocess.check_output(
                [
                    sys.executable,
                    "-m",
                    "lingrep",
                    "observations",
                    "--ling",
                    exe,
                    "--corpus",
                    target,
                    "--patterns",
                    catalog,
                    "--unit",
                    "unit",
                    "--feature",
                    "person",
                ]
            )
            rows = list(map(json.loads, stream.splitlines()))
            self.assertEqual([row["counts"]["person"] for row in rows], [1, 0])
            self.assertNotEqual(rows[0]["analysis_identity"], identity.analysis)
