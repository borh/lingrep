import importlib.util
import io
from pathlib import Path
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "profile_cpu.py"
spec = importlib.util.spec_from_file_location("profile_cpu", SCRIPT)
profile = importlib.util.module_from_spec(spec)
spec.loader.exec_module(profile)

LIBC = "/nix/store/x-glibc/lib/libc.so.6"
LING = "/repo/target/profiling/ling"

# Two samples in `perf script -F tid,period,ip,sym,dso --no-inline` format: a
# zstd leaf under corpus decoding that reaches `_start`, and a sort leaf whose
# stack was cut short below the summarize frame.
SCRIPT_OUTPUT = f"""\
2712103     300
\t    555557e87b18 ZSTD_decompressSequences_bmi2.constprop.0 ({LING})
\t    555556c2f980 lingrep_corpus::tokens::decode_block_indexed ({LING})
\t    555556c2f000 lingrep::main ({LING})
\t    7ffff7fe2be7 _start ({LIBC})

2712104     100
\t    555557e00000 rayon::slice::sort::recurse::<[u32; 11], <[u32; 11] as core::cmp::PartialOrd>::lt> ({LING})
\t    555557e00100 <lingrep::window_summary::WindowTally>::finalize ({LING})
"""


class ParseTests(unittest.TestCase):
    def test_samples_carry_period_and_leaf_first_frames(self):
        samples = profile.parse_perf_script(SCRIPT_OUTPUT)
        self.assertEqual([period for period, _ in samples], [300, 100])
        self.assertEqual(samples[0][1][0],
                         ("ZSTD_decompressSequences_bmi2.constprop.0", LING))
        self.assertEqual(samples[0][1][-1], ("_start", LIBC))

    def test_perf_stat_csv_values_and_uncounted_events(self):
        counters = profile.parse_perf_stat(
            "1000,,cycles:u,0.50,100.00,,\n2500,,instructions:u,0.20,100.00,2.50,insn per cycle\n"
            "<not supported>,,L1-dcache-loads:u,0,100.00,,\n")
        self.assertEqual(counters["cycles:u"], 1000.0)
        self.assertIsNone(counters["L1-dcache-loads:u"])
        self.assertEqual(profile.derived_counters(counters)["instructions per cycle"], 2.5)


class AttributionTests(unittest.TestCase):
    def test_owner_module_of_workspace_symbols(self):
        cases = {
            "lingrep_corpus::tokens::decode_block_indexed": "lingrep_corpus::tokens",
            "<lingrep_core::fsm::matcher::compiled::CompiledCatalog>::try_find_matches_with::"
            "<lingrep_core::fsm::binding::BoundExecutionTokens>": "lingrep_core::fsm::matcher::compiled",
            "<alloc::string::String as lingrep_core::token_match::storage::TokenSequence>::len":
                "lingrep_core::token_match::storage",
        }
        for symbol, module in cases.items():
            with self.subTest(symbol=symbol):
                self.assertEqual(profile.owner_module(symbol), module)

    def test_workspace_type_as_generic_argument_is_not_workspace_code(self):
        for symbol in ("<alloc::vec::Vec<lingrep_core::fsm::types::Match>>::push",
                       "<core::iter::adapters::GenericShunt<core::iter::adapters::map::Map<"
                       "lingrep_corpus::tokens::decode_block_indexed::{closure#8}>>>::next"):
            with self.subTest(symbol=symbol):
                self.assertIsNone(profile.owner_module(symbol))

    def test_sample_is_charged_to_innermost_workspace_frame(self):
        frames = [("_rjem_malloc", LING), ("<alloc::vec::Vec<lingrep_core::fsm::types::Match>>::push", LING),
                  ("<lingrep::window_summary::WindowTally>::finalize", LING), ("lingrep::main", LING)]
        self.assertEqual(profile.attribute(frames), ("summarize", "lingrep::window_summary"))

    def test_samples_without_workspace_frames_have_named_fallbacks(self):
        cases = [([("rayon_core::registry::WorkerThread::wait_until_cold", LING)],
                  "scheduler (no workspace frame)"),
                 ([("<[u32; 11] as core::cmp::PartialOrd>::lt", LING),
                   ("rayon::slice::sort::recurse::<[u32; 11], fn>", LING),
                   ("rayon_core::join::join_context::{closure#0}", LING)],
                  "rayon::slice::sort (no workspace frame)"),
                 ([("_dl_relocate_object", "/lib/ld-linux-x86-64.so.2")], "dynamic loader"),
                 ([("__memmove_avx512_unaligned_erms", LIBC)], "other (no workspace frame)")]
        for frames, phase in cases:
            with self.subTest(phase=phase):
                self.assertEqual(profile.attribute(frames)[0], phase)

    def test_sample_without_frames_is_reported_as_such(self):
        self.assertEqual(profile.attribute([]), ("no call chain", None))

    def test_glibc_entry_point_aliases_end_a_complete_stack(self):
        for root in ("_start", "__GI___clone3", "start_thread", "_dl_start_user"):
            with self.subTest(root=root):
                self.assertFalse(profile.is_truncated([("lingrep::main", LING), (root, LIBC)]))
        self.assertTrue(profile.is_truncated([("lingrep::main", LING), ("[unknown]", "[unknown]")]))

    def test_leaf_library_identifies_c_symbols_and_rust_crates(self):
        self.assertEqual(profile.library_of("ZSTD_buildFSETable_body_bmi2", LING), "zstd")
        self.assertEqual(profile.library_of("<compact_str::CompactString>::new::<&str>", LING),
                         "compact_str")
        self.assertEqual(profile.library_of("__memcmp_evex_movbe", LIBC), "libc")


class OutputTests(unittest.TestCase):
    def test_run_identity_and_elapsed_time_do_not_count_as_output_differences(self):
        first = (b'{"data":{"run_id":"ced15c4e","mode":"summarize"}}\n'
                 b'{"data":{"elapsed_millis":645,"records":272}}\nfull coverage; completed in 649 ms\n')
        second = first.replace(b"ced15c4e", b"7c17b1e9").replace(b"645", b"636").replace(b"649", b"673")
        self.assertEqual(profile.stable_output(first), profile.stable_output(second))
        self.assertNotEqual(profile.stable_output(first),
                            profile.stable_output(first.replace(b"272", b"271")))

    def test_completed_query_supplies_the_scanned_token_count(self):
        query = b'{"schema":"lingrep.query/v2","type":"complete","data":{"counters":{"tokens_scanned":9}}}\n'
        output = io.BytesIO(b'{"type":"match","data":{"tokens_scanned":100}}\n' + query)
        _, scanned = profile.output_facts(output)
        self.assertEqual(scanned, 9)
        self.assertIsNone(profile.output_facts(io.BytesIO(b'no query counters\n'))[1])


class SummaryTests(unittest.TestCase):
    def test_shares_are_weighted_by_period_and_truncation_is_reported(self):
        summary = profile.summarize_samples(profile.parse_perf_script(SCRIPT_OUTPUT))
        phases = {row["name"]: row["percent"] for row in summary["phase"]}
        self.assertEqual(phases, {"read corpus": 75.0, "summarize": 25.0})
        self.assertTrue(all("interval" not in row for row in summary["phase"]))
        self.assertEqual(summary["truncated_percent"], 50.0)
        inclusive = {row["name"]: row["percent"] for row in summary["inclusive"]}
        self.assertEqual(inclusive["lingrep::main"], 75.0)
        self.assertNotIn("_start", inclusive)

    def test_folded_stacks_run_root_to_leaf_without_generic_arguments(self):
        summary = profile.summarize_samples(profile.parse_perf_script(SCRIPT_OUTPUT))
        self.assertIn("<lingrep::window_summary::WindowTally>::finalize;rayon::slice::sort::recurse",
                      summary["folded"])
        self.assertEqual(summary["folded"]["_start;lingrep::main;"
                                           "lingrep_corpus::tokens::decode_block_indexed;"
                                           "ZSTD_decompressSequences_bmi2.constprop.0"], 300)


if __name__ == "__main__":
    unittest.main()
