import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
import unittest


RUNNER = Path(__file__).resolve().parents[1] / "rewind-test.py"


@unittest.skipUnless(sys.platform == "linux" and platform.machine() == "x86_64", "Linux x86_64 runner")
class RewindTest(unittest.TestCase):
    def test_stages_the_selected_test_and_rejects_an_unknown_name(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)

            def executable(name, source):
                path = directory / name
                path.write_text(f"#!{sys.executable}\n" + source, encoding="utf-8")
                path.chmod(0o755)
                return path

            binary = executable(
                "suite", "import sys\n"
                "if 'module::selected' in sys.argv: print('module::selected: test')\n"
            )
            fixture = directory / "fixture.txt"
            fixture.write_text("guest input")
            artifact = {
                "reason": "compiler-artifact", "executable": str(binary),
                "manifest_path": str(directory / "Cargo.toml"),
                "profile": {"test": True},
            }
            executable("cargo", "print(" + repr(json.dumps(artifact)) + ")\n")
            loader = directory / "loader-alias"
            loader_target = directory / "loader"
            loader_target.write_text("dynamic loader", encoding="utf-8")
            loader.symlink_to(loader_target)
            ldd_output = f"{loader} => {loader_target} (0x1234)"
            executable("ldd", f"print({ldd_output!r})\n")
            executable(
                "rewind",
                "import pathlib, sys\n"
                "if sys.argv[1] != 'check': sys.exit(99)\n"
                "args = sys.argv[2:]\n"
                "root = pathlib.Path(args[args.index('--root') + 1])\n"
                "guest = lambda path: root / path.lstrip('/')\n"
                "separator = args.index('--')\n"
                f"assert guest({str(fixture)!r}).read_text() == 'guest input'\n"
                f"assert guest({str(loader)!r}).read_text() == 'dynamic loader'\n"
                "assert guest(args[separator + 1]).is_file()\n"
                "assert args[separator + 2:] == ['module::selected', '--exact', '--include-ignored']\n"
                "assert args[args.index('--property') + 1] == 'exit-zero'\n"
                "assert 'REWIND_TEST_TOKEN=secret' not in args\n"
                "print('checked exact test')\n"
                "sys.exit(17)\n",
            )

            command = [
                sys.executable, str(RUNNER), "-p", "fixture", "--lib", "--include", str(fixture),
            ]
            env = os.environ | {
                "PATH": str(directory) + os.pathsep + os.environ["PATH"],
                "REWIND_TEST_TOKEN": "secret",
            }
            good = subprocess.run([*command, "module::selected"], env=env, capture_output=True, text=True)
            self.assertEqual(good.returncode, 17, good.stdout + good.stderr)
            self.assertIn("checked exact test", good.stdout)
            missing = subprocess.run([*command, "module::missing"], env=env, capture_output=True, text=True)
            self.assertEqual(missing.returncode, 2, missing.stdout + missing.stderr)
            self.assertIn("unknown test", missing.stderr)
            self.assertNotIn("checked exact test", missing.stdout)
