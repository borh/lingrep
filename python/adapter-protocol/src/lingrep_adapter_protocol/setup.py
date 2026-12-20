from __future__ import annotations

import argparse
import importlib
import importlib.metadata
import json
import os
import platform
import shutil
import sys
import tempfile
from pathlib import Path

from .resources import (
    RUNTIME_IDENTITY_FILE,
    canonical_json,
    implementation_manifest_digest,
    runtime_identity,
    runtime_receipt_path,
    validate_runtime,
)


def _copy_package(package: str, destination: Path) -> Path:
    source = Path(importlib.import_module(package).__file__).parent
    destination.mkdir(parents=True)
    for file in source.glob("*.py"):
        shutil.copyfile(file, destination / file.name)
    return source


def _project_file(source: Path, name: str) -> Path:
    bundled = source / "_project" / name
    if bundled.is_file():
        return bundled
    return source.parents[1] / name


def _stage_code(root: Path, kind: str) -> None:
    package = f"lingrep_{kind}_adapter"
    project = root / f"{kind}-adapter"
    source = _copy_package(package, project / "src" / package)
    for name in ("pyproject.toml", "uv.lock", f"bin/lingrep-{kind}-adapter"):
        target = project / name
        target.parent.mkdir(parents=True, exist_ok=True)
        original = (
            source / "uv.lock"
            if name == "uv.lock" and (source / "uv.lock").is_file()
            else _project_file(source, name)
        )
        if not original.is_file():
            raise ValueError(
                f"adapter distribution is missing {name}; reinstall its wheel"
            )
        shutil.copyfile(original, target)
    protocol = root / "adapter-protocol"
    source = _copy_package(
        "lingrep_adapter_protocol", protocol / "src" / "lingrep_adapter_protocol"
    )
    shutil.copyfile(
        _project_file(source, "pyproject.toml"), protocol / "pyproject.toml"
    )


def _runtime_receipt(resource_root: Path) -> dict:
    bundle = runtime_receipt_path(resource_root).parent
    python = sys.executable
    try:
        Path(python).relative_to(bundle.parent)
    except ValueError:
        pass
    else:
        python = os.path.relpath(python, bundle)
    return {
        "python": python,
        "python_release": f"{sys.implementation.name}-{platform.python_version()}",
        "python_version": sys.version,
        "packages": sorted(
            (distribution.metadata["Name"], distribution.version)
            for distribution in importlib.metadata.distributions()
        ),
    }


def _write_runtime(resource_root: Path, receipt: dict) -> None:
    runtime_receipt_path(resource_root).write_text(json.dumps(receipt, sort_keys=True))
    (resource_root / RUNTIME_IDENTITY_FILE).write_bytes(
        canonical_json(runtime_identity(receipt)) + b"\n"
    )


def _runtime_python(resource_root: Path) -> Path:
    path = runtime_receipt_path(resource_root)
    if not path.is_file():
        raise ValueError(
            "output has no runtime receipt beside its model; "
            "choose a new --output and rerun setup"
        )
    return path.parent / json.loads(path.read_text())["python"]


def _packages(values: list[str]) -> dict[str, str]:
    result = {}
    for value in values:
        key, separator, package = value.partition("=")
        if not separator or not key or not package or key in result:
            raise ValueError("--package must be a unique PROCESSOR=PACKAGE pair")
        result[key] = package
    return result


def setup(kind: str, argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog=f"lingrep-{kind}-setup")
    parser.add_argument(
        "--output", required=True, type=Path, help="persistent analyzer directory"
    )
    if kind == "spacy":
        parser.add_argument(
            "--backend",
            choices=("cpu", "cuda", "rocm", "mps"),
            help="default: mps on Apple Silicon when the installed Torch "
            "reports MPS available, otherwise cpu",
        )
    else:
        parser.add_argument("--backend", choices=("cpu", "cuda", "rocm"), default="cpu")
    parser.add_argument("--probe-text", required=True)
    parser.add_argument(
        "--offline",
        action="store_true",
        help="do not download files: use an installed spaCy model that requires no "
        "Hugging Face weights, or a local Stanza resource root",
    )
    if kind == "spacy":
        parser.add_argument(
            "--model",
            required=True,
            help="installed model package or local model directory",
        )
    else:
        parser.add_argument("--language", required=True)
        parser.add_argument("--package", action="append", required=True)
        parser.add_argument("--resource-root", type=Path)
    args = parser.parse_args(argv)
    try:
        if args.backend is None:
            from lingrep_spacy_adapter.adapter import default_spacy_backend

            args.backend = default_spacy_backend(platform.system(), platform.machine())
        output = args.output.absolute()
        config = output / "analyzer.toml"
        if output.exists():
            if not config.is_file():
                raise ValueError(
                    f"output already exists without an analyzer configuration: {output}"
                )
            previous = json.loads((output / "setup.json").read_text())
            requested = _request(kind, args)
            if previous != requested:
                raise ValueError(
                    "output belongs to a different setup; "
                    "choose a new --output directory"
                )
            if not _runtime_python(output / "model").is_file():
                raise ValueError(
                    "cached Python environment was removed; "
                    "choose a new --output and rerun setup"
                )
            validate_runtime(output / "model")
            print(config)
            return 0
        packages = _packages(args.package) if kind == "stanza" else {}
        if kind == "stanza" and args.offline and args.resource_root is None:
            raise ValueError("--offline requires --resource-root for Stanza")
        output.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(
            prefix=".lingrep-setup-", dir=output.parent
        ) as temporary:
            root = Path(temporary)
            _stage_code(root, kind)
            model = root / "model"
            if kind == "spacy":
                from lingrep_spacy_adapter.adapter import initialize_spacy_backend

                initialize_spacy_backend(args.backend)
                from lingrep_spacy_adapter.bundle import (
                    prepare_model_bundle,
                    save_model,
                )

                save_model(args.model, model, offline=args.offline)
                prepare_model_bundle(model, probe_text=args.probe_text)
            else:
                from lingrep_stanza_adapter.adapter import _initialize_backend

                stanza, *_ = _initialize_backend(args.backend)
                from lingrep_stanza_adapter.bundle import prepare_model_bundle

                if args.resource_root is not None:
                    shutil.copytree(
                        args.resource_root,
                        model,
                        ignore=shutil.ignore_patterns("__pycache__", "*.pyc"),
                    )
                else:
                    stanza.download(
                        args.language,
                        model_dir=str(model),
                        processors=packages,
                        package=None,
                        verbose=False,
                    )
                prepare_model_bundle(
                    model,
                    language=args.language,
                    probe_text=args.probe_text,
                    packages=packages,
                )
            receipt = _runtime_receipt(output / "model")
            receipt["implementation_digest"] = implementation_manifest_digest(
                root, kind
            )
            _write_runtime(model, receipt)
            (root / "setup.json").write_text(
                json.dumps(_request(kind, args), sort_keys=True)
            )
            config_text = (
                f'version = 1\nkind = "{kind}"\npython = {json.dumps(sys.executable)}\n'
                f'entrypoint = "{kind}-adapter/bin/lingrep-{kind}-adapter"\n'
                f'model = "model"\nbackend = "{args.backend}"\n'
            )
            (root / "analyzer.toml").write_text(config_text)
            os.rename(root, output)
        print(config)
        return 0
    except Exception as error:
        print(f"lingrep-{kind}-setup: {error}", file=sys.stderr)
        return 1


def _request(kind: str, args: argparse.Namespace) -> dict:
    return {
        key: str(value) if isinstance(value, Path) else value
        for key, value in {"kind": kind, **vars(args)}.items()
        if key not in {"output", "offline"}
    }
