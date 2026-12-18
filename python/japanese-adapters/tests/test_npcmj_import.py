import io
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from types import SimpleNamespace

import adapter
from npcmj_import import label_features, sentence, trees

OVERT_AND_EMPTY = """
( (IP-MAT (PP-SBJ (NP;{PERSON} (NPR 花子))
                  (P-ROLE が))
          (COMMENT {annotator note})
          (NP-OB1 *pro*)
          (PP-1 (NP (N 街))
                (P-ROLE *で*))
          (PP-LOC *ICH*-1)
          (VB 泣い)
          (AX *)
          (AXD た)
          (PU 。))
  (ID 1_misc_test;TEXT1;speaker=A))
"""

EMPTY_PHRASE_FIRST = """
(
 (FRAG (IP-ADV (NP-SBJ *pro*)
               (VB *))
       (NP;*SBJ* (PP (NP (N 猫))
                     (P-ROLE の))
                 (N 尻尾))
       (PU 。))
 (ID 2_misc_test))
"""

NO_OVERT_TOKEN = "( (IP-MAT (NP-SBJ *pro*) (VB *)) (ID 3_misc_test))"


def phrase(start, end, label, features, governor=None, memo=None, head=None):
    span = {"kind": "npcmj.phrase", "start": start, "end": end, "label": label}
    if head is not None:
        span["head"] = head
    span["annotations"] = {"features": features}
    if memo is not None:
        span["annotations"]["memo"] = memo
    if governor is not None:
        span["governor"] = governor
    return span


class NpcmjImportTest(unittest.TestCase):
    def test_overt_leaves_become_words_and_phrases_become_nested_spans(self):
        [tree] = trees(OVERT_AND_EMPTY)
        self.assertEqual(
            sentence(tree),
            (
                "1_misc_test;TEXT1;speaker=A",
                [
                    {"text": "花子", "xpos": "NPR"},
                    {"text": "が", "xpos": "P-ROLE"},
                    {"text": "街", "xpos": "N"},
                    {"text": "泣い", "xpos": "VB"},
                    {"text": "た", "xpos": "AXD"},
                    {"text": "。", "xpos": "PU"},
                ],
                [
                    phrase(
                        0,
                        6,
                        "IP-MAT",
                        [
                            "category=IP-MAT",
                            "covert=NP-OB1 *pro*",
                            "covert=PP-LOC *ICH*",
                            "covert=AX *",
                        ],
                        head=3,
                    ),
                    phrase(0, 2, "PP-SBJ", ["category=PP", "function=SBJ"], 0, head=0),
                    phrase(0, 1, "NP", ["category=NP"], 1, "{PERSON}", head=0),
                    phrase(
                        2,
                        3,
                        "PP",
                        ["category=PP", "covert=P-ROLE *で*", "ich=PP-LOC"],
                        0,
                        head=2,
                    ),
                    phrase(2, 3, "NP", ["category=NP"], 3, head=2),
                ],
                [],
            ),
        )

    def test_phrases_without_overt_tokens_are_dropped_and_governors_renumbered(self):
        [tree] = trees(EMPTY_PHRASE_FIRST)
        sent_id, words, spans, _ = sentence(tree)
        self.assertEqual(sent_id, "2_misc_test")
        self.assertEqual([w["text"] for w in words], ["猫", "の", "尻尾", "。"])
        self.assertEqual(
            spans,
            [
                phrase(0, 4, "FRAG", ["category=FRAG"], head=2),
                phrase(0, 3, "NP", ["category=NP"], 0, "*SBJ*", head=2),
                phrase(0, 2, "PP", ["category=PP"], 1, head=0),
                phrase(0, 1, "NP", ["category=NP"], 2, head=0),
            ],
        )

    def test_misplaced_wrapper_children_keep_every_word(self):
        stray_sibling = "( (IP-MAT (VB 寝る)) (PU 。) (ID 1_x))"
        labelled_wrapper = "(FRAG (PUL （) (NP (N 注)) (PUR ）) (ID 2_x))"
        self.assertEqual(
            [sentence(tree)[1:3] for tree in trees(stray_sibling + labelled_wrapper)],
            [
                (
                    [{"text": "寝る", "xpos": "VB"}, {"text": "。", "xpos": "PU"}],
                    [phrase(0, 1, "IP-MAT", ["category=IP-MAT"], head=0)],
                ),
                (
                    [
                        {"text": "（", "xpos": "PUL"},
                        {"text": "注", "xpos": "N"},
                        {"text": "）", "xpos": "PUR"},
                    ],
                    [
                        phrase(0, 3, "FRAG", ["category=FRAG"], head=1),
                        phrase(1, 2, "NP", ["category=NP"], 0, head=1),
                    ],
                ),
            ],
        )

    def test_a_phrase_head_is_its_rightmost_content_word_or_untagged_child_head(self):
        cases = {
            "the lexical verb heads, not the particle and auxiliaries after it": (
                (
                    "(IP-MAT (PP-SBJ (NP (PRO 彼)) (P-ROLE が))"
                    " (VB 食べ) (P-CONN て) (VB2 い) (AXD た) (PU 。))"
                ),
                [("IP-MAT", 2), ("PP-SBJ", 0), ("NP", 0)],
            ),
            "a copular clause heads on its predicate noun": (
                "(IP-MAT (NP-PRD (N 学生)) (AX だ))",
                [("IP-MAT", 0), ("NP-PRD", 0)],
            ),
            "the lexical verb heads, not the modal formal noun after it": (
                "(IP-MAT (VB なる) (FN ん) (AX だ))",
                [("IP-MAT", 0)],
            ),
            "the verbal noun heads, not the light verb after it": (
                "(IP-MAT (N 実施) (VB0 する))",
                [("IP-MAT", 0)],
            ),
            "a complementizer phrase heads on its clause": (
                "(CP-THT (IP-SUB (VB 来る)) (P-COMP と))",
                [("CP-THT", 0), ("IP-SUB", 0)],
            ),
            "a phrase of function words and function-tagged children has no head": (
                "(FRAG (PP-SBJ (NP (N 猫)) (P-ROLE が)) (PU 。))",
                [("FRAG", None), ("PP-SBJ", 0), ("NP", 0)],
            ),
        }
        for case, (tree, heads) in cases.items():
            with self.subTest(case=case):
                [parsed] = trees(f"( {tree} (ID 1_x))")
                spans = sentence(parsed)[2]
                self.assertEqual([(s["label"], s.get("head")) for s in spans], heads)

    def test_bare_atom_beside_subtrees_is_dropped_with_a_warning(self):
        [tree] = trees("( (NP (NUM 1) SYM (NUM 2)) (ID 1_x))")
        _, words, spans, warnings = sentence(tree)
        self.assertEqual([w["text"] for w in words], ["1", "2"])
        self.assertEqual(spans, [phrase(0, 2, "NP", ["category=NP"], head=1)])
        self.assertEqual(warnings, ["dropped bare atoms ['SYM'] under NP"])

    def test_clause_types_stay_in_the_category_and_other_segments_are_functions(self):
        cases = {
            "NP-SBJ": ["category=NP", "function=SBJ"],
            "IP-MAT": ["category=IP-MAT"],
            "IP-ADV2": ["category=IP-ADV2"],
            "IP-ADV-SCON-CND": ["category=IP-ADV", "function=SCON", "function=CND"],
            "CP-QUE-OB1": ["category=CP-QUE", "function=OB1"],
            "multi-sentence": ["category=multi-sentence"],
        }
        for label, features in cases.items():
            with self.subTest(label=label):
                self.assertEqual(label_features(label), features)

    def test_unpaired_ich_index_is_reported_and_not_linked(self):
        [tree] = trees("( (IP-MAT (PP-2 (N 街)) (VB 行く)) (ID 1_x))")
        _, _, spans, warnings = sentence(tree)
        self.assertEqual(spans[1]["annotations"]["features"], ["category=PP"])
        self.assertEqual(warnings, ["index -2 has no matching *ICH*-2 pair"])

    def test_conllu_output_starts_each_file_at_its_first_emitted_sentence(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "misc_test.psd"
            path.write_text(NO_OVERT_TOKEN + EMPTY_PHRASE_FIRST, encoding="utf-8")
            output = io.BytesIO()
            with redirect_stdout(io.TextIOWrapper(output, encoding="utf-8")) as out:
                adapter.import_npcmj(SimpleNamespace(input=[str(path)]))
                out.flush()
        spans = (
            '[{"kind":"npcmj.phrase","start":0,"end":4,"label":"FRAG","head":2,'
            '"annotations":{"features":["category=FRAG"]}},'
            '{"kind":"npcmj.phrase","start":0,"end":3,"label":"NP","head":2,'
            '"annotations":{"features":["category=NP"],"memo":"*SBJ*"},"governor":0},'
            '{"kind":"npcmj.phrase","start":0,"end":2,"label":"PP","head":0,'
            '"annotations":{"features":["category=PP"]},"governor":1},'
            '{"kind":"npcmj.phrase","start":0,"end":1,"label":"NP","head":0,'
            '"annotations":{"features":["category=NP"]},"governor":2}]'
        )
        self.assertEqual(
            output.getvalue().decode(),
            "# newdoc id = misc_test\n"
            "# sent_id = 2_misc_test\n"
            f"# lingrep_spans = {spans}\n"
            "1\t猫\t_\t_\tN\t_\t_\t_\t_\tSpaceAfter=No\n"
            "2\tの\t_\t_\tP-ROLE\t_\t_\t_\t_\tSpaceAfter=No\n"
            "3\t尻尾\t_\t_\tN\t_\t_\t_\t_\tSpaceAfter=No\n"
            "4\t。\t_\t_\tPU\t_\t_\t_\t_\tSpaceAfter=No\n\n",
        )

    def test_malformed_trees_are_rejected(self):
        cases = {
            "( (IP-MAT (N 猫)) (ID 1_x)": "unbalanced",
            "( (IP-MAT (N 猫)))": "ID",
        }
        for text, message in cases.items():
            with self.subTest(text=text), self.assertRaisesRegex(ValueError, message):
                for tree in trees(text):
                    sentence(tree)


if __name__ == "__main__":
    unittest.main()
