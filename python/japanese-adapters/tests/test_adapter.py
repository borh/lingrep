import io
import unittest
from contextlib import nullcontext
from types import SimpleNamespace
from unittest.mock import Mock, patch

import adapter
from adapter import align, cabocha_sentence, knp_records, knp_sentence, kytea_sentence


class AdapterTest(unittest.TestCase):
    def test_cabocha_lattice_preserves_chunks_and_dictionary_fields(self):
        words, spans = cabocha_sentence(
            [
                "* 0 1D 0/1 0.5",
                '猫\t名詞,一般,*,*,*,*,ネコ,猫,猫,"ネ,コ"',
                "が\t助詞,格助詞,*,*,*,*",
                "* 1 -1D 0/0 0.0",
                "寝る\t動詞,一般,*,*,下一段,終止形,ネル,寝る,寝る,ネル",
            ]
        )
        self.assertEqual([word["text"] for word in words], ["猫", "が", "寝る"])
        self.assertEqual(words[0]["lemma"], "猫")
        self.assertNotIn("lemma", words[1])
        self.assertEqual(
            spans,
            [
                {"kind": "bunsetsu", "start": 0, "end": 2, "head": 0, "governor": 1},
                {"kind": "bunsetsu", "start": 2, "end": 3, "head": 2},
            ],
        )
        with self.assertRaises(ValueError):
            cabocha_sentence(["* 0 4D 0/0 0.0", "猫\t名詞"])

    def test_alignment_consumes_only_whitespace_between_exact_surfaces(self):
        self.assertEqual(
            align(" 猫\t猫🐕 ", ["猫", "猫", "🐕"]), [[1, 4], [5, 8], [8, 12]]
        )
        self.assertEqual(
            align("猫  犬", ["猫", " ", " ", "犬"]), [[0, 3], [3, 4], [4, 5], [5, 8]]
        )
        with self.assertRaises(ValueError):
            align("猫犬猫", ["猫", "猫"])

    def test_knp_original_alignment_maps_normalization_and_edits(self):
        from source_alignment import original_word_spans

        self.assertEqual(
            original_word_spans(
                " ｶﾞﾗｽの窓。\r\n天気きです", ["ガラス", "の", "窓", "。", "天気", "です"]
            ),
            [(1, 5), (5, 6), (6, 7), (7, 8), (10, 12), (13, 15)],
        )
        self.assertEqual(
            original_word_spans("窓を空ける", ["窓", "を", "開ける"]),
            [(0, 1), (1, 2), (2, 5)],
        )
        self.assertEqual(
            original_word_spans("猫寝る", ["猫", "が", "寝る"]), [(0, 1), None, (1, 3)]
        )
        self.assertEqual(original_word_spans("猫猫窓", ["猫", "窓"]), [None, (2, 3)])

    def test_kytea_escapes_and_missing_tag_slots(self):
        words, spans = kytea_sentence(
            r"\//補助記号/スラッシュ 猫/__LINGREP_MISSING__/ネコ", True
        )
        self.assertEqual(spans, [])
        self.assertEqual(
            words,
            [
                {"text": "/", "xpos": "補助記号", "kytea.pron": "スラッシュ"},
                {"text": "猫", "kytea.pron": "ネコ"},
            ],
        )
        with self.assertRaises(ValueError):
            kytea_sentence("猫/ネコ", True)
        self.assertEqual(kytea_sentence(r"\  猫", False)[0][0], {"text": " "})

    def test_knp_keeps_layers_separate_and_leaves_unmarked_heads_none(self):
        records = list(
            knp_records(
                io.BytesIO(
                    (
                        "# S-ID:test-1\n* 0 1D\n+ 0 2D\n"
                        '猫 ねこ 猫 名詞 6 普通名詞 1 * 0 * 0 "NIL" <文節主辞><基本句-主辞>\n'
                        "+ 1 2D\nが が が 助詞 9 格助詞 1 * 0 * 0 NIL\n"
                        "* 1 -1D\n+ 2 -1D\n寝る ねる 寝る 動詞 2 * 0 * 0 基本形 2 NIL\nEOS\n"
                    ).encode()
                )
            )
        )
        words, spans, sent_id = knp_sentence(records[0])
        self.assertEqual(sent_id, "test-1")
        self.assertEqual([word["text"] for word in words], ["猫", "が", "寝る"])
        self.assertEqual(
            [(s["kind"], s.get("head"), s.get("governor")) for s in spans],
            [
                ("bunsetsu", 0, 1),
                ("bunsetsu", None, None),
                ("knp.base_phrase", 0, 4),
                ("knp.base_phrase", None, 4),
                ("knp.base_phrase", None, None),
            ],
        )
        with self.assertRaisesRegex(ValueError, "EOS"):
            list(knp_records(io.BytesIO(b"# S-ID:incomplete\n")))

    def test_knp_ideographic_and_escaped_ascii_spaces_are_morpheme_fields(self):
        words, _, _ = knp_sentence(
            [
                "* -1D",
                "+ -1D",
                '　 　 　 特殊 1 空白 6 * 0 * 0 "代表表記:　/　"',
                r"\␣ \␣ \␣ 特殊 1 空白 6 * 0 * 0 NIL",
            ]
        )
        self.assertEqual([word["text"] for word in words], ["　", " "])
        self.assertEqual(
            align("　 ", [word["text"] for word in words]), [[0, 3], [3, 4]]
        )

    def test_live_knp_sends_stable_sentence_ids_for_inputs(self):
        text = "猫が寝る。"
        morph = f"{text} {text} {text} 名詞 6 普通名詞 1 * 0 * 0 NIL\n"
        juman = SimpleNamespace(
            stdin=io.BytesIO(), stdout=io.BytesIO((morph + "EOS\n").encode() * 3)
        )
        knp = SimpleNamespace(
            stdin=io.BytesIO(),
            stdout=io.BytesIO(("* -1D\n+ -1D\n" + morph + "EOS\n").encode() * 3),
        )
        handshake = Mock(limits={"max_record_bytes": 1 << 20}, projection=())

        def send_batch(_stdin, _stdout, _limits, _segmentation, write_batch):
            write_batch(
                [{"input_id": 42, "text": text}, {"input_id": 45, "text": text}],
                Mock(),
            )

        args = SimpleNamespace(
            provider="knp",
            pos_reading=False,
            binary="knp",
            knprc="knprc",
            jumanpp="jumanpp",
            model="model",
        )
        with (
            patch.object(adapter.RunHandshake, "read", return_value=handshake),
            patch.object(
                adapter, "analyzer", side_effect=[nullcontext(juman), nullcontext(knp)]
            ),
            patch.object(adapter, "serve_batches", side_effect=send_batch),
        ):
            adapter.run(args)
        requests = knp.stdin.getvalue().decode().split("EOS\n")
        self.assertEqual(
            requests[1:3],
            ["# S-ID:lingrep-42-1\n" + morph, "# S-ID:lingrep-45-1\n" + morph],
        )

    def test_knp_distinguishes_unannotated_phrase_headers_from_typed_links(self):
        _, spans, _ = knp_sentence(
            [
                "* 1P <並列>",
                "+ 1A <体言>",
                "猫 ねこ 猫 名詞 6 普通名詞 1 * 0 * 0 NIL",
                "* -1D",
                "+ <主節>",
                "いる いる いる 動詞 2 * 0 母音動詞 1 基本形 2 NIL",
            ]
        )
        self.assertEqual(
            spans[0]["annotations"], {"dependency_type": "P", "features": ["並列"]}
        )
        self.assertEqual(spans[1]["annotations"], {"dependency_type": "D"})
        self.assertEqual(
            spans[2]["annotations"], {"dependency_type": "A", "features": ["体言"]}
        )
        self.assertEqual(spans[3]["annotations"], {"features": ["主節"]})
        self.assertNotIn("governor", spans[3])
        words, _, _ = knp_sentence(
            ["*", "+", "猫 ねこ 猫 名詞 6 普通名詞 1 * 0 * 0 NIL"]
        )
        self.assertEqual(words[0]["text"], "猫")

    def test_knp_keeps_numeric_ids_and_raw_ambiguity_with_one_token(self):
        words, _, _ = knp_sentence(
            [
                "*",
                "+",
                (
                    '北 きた 北 名詞 6 普通名詞 1 * 0 * 0 "代表表記:北/きた" '
                    "<漢字><ALT-北-ほく-北-6-1-0-0-NIL><ALT-別-ほく-北-6-1-0-0-NIL>"
                    "<ALT-北-ほ-く-北-6-1-0-0-NIL>"
                ),
            ],
            import_misc=True,
        )
        self.assertEqual(len(words), 1)
        self.assertEqual(words[0]["juman.posid"], "6")
        fields = words[0]["misc"]
        self.assertIn(("juman.semantics", '"代表表記:北/きた"'), fields)
        self.assertIn(("juman.semantic", "代表表記:北/きた"), fields)
        self.assertEqual(
            len([value for key, value in fields if key == "knp.feature"]), 4
        )
        alternates = [value for key, value in fields if key == "knp.alternate"]
        self.assertEqual(len(alternates), 1)
        self.assertIn('"juman.reading":"ほく"', alternates[0])
