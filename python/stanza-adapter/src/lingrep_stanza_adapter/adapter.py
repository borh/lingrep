from __future__ import annotations

import ctypes
import importlib
import importlib.metadata
import platform
import socket
from collections.abc import Callable, Iterable, Sequence
from pathlib import Path
from typing import Any, BinaryIO, Literal

from lingrep_adapter_protocol import (
    BatchResponse,
    LoadedPipeline,
    RunHandshake,
    serve_batches,
)
from lingrep_adapter_protocol import (
    ProjectionAttribute as ProjectionAttribute,
)
from lingrep_adapter_protocol import (
    _json_string_size as _json_string_size,
)

from .bundle import (
    BASE_UD_FEATURE_NAMES,
    _is_feature_key,
    load_profile,
    resource_manifest_digest,
    selection_digest,
)

# Identifies this adapter's token output for a given model and runtime, and is
# mirrored by STANZA_ADAPTER_SEMANTICS_REVISION in lingrep-core's
# execution/external_process.rs. Replace both when the output changes.
ADAPTER_SEMANTICS_REVISION = "lingrep.stanza-adapter/v1"

ValueKind = Literal["scalar", "string_set"]
Segmentation = Literal["input", "analyzer"]
Profile = Literal["tokenize", "morphology"]
Backend = Literal["cpu", "cuda", "rocm"]


PipelineLoader = Callable[[str, str, str, str, str], LoadedPipeline]


def analyze_text(
    pipeline: Callable[[str], Any],
    text: str,
    projection: Sequence[ProjectionAttribute],
    profile: Profile,
    segmentation: Segmentation,
    resident_limit: int | None = None,
) -> list[dict[str, Any]]:
    """Invokes Stanza only after provider-specific input admission."""

    if segmentation == "input" and ("\r" in text or "\n" in text):
        raise ValueError("Stanza input segmentation rejects CR or LF")
    document = pipeline(text)
    if getattr(document, "text", text) != text:
        raise ValueError("Stanza changed the admitted document text")
    return list(
        iter_analyzed_sentences(
            document,
            text,
            projection,
            profile,
            segmentation,
            resident_limit=resident_limit,
        )
    )


def iter_analyzed_sentences(
    document: Any,
    admitted_text: str,
    projection: Sequence[ProjectionAttribute],
    profile: Profile,
    segmentation: Segmentation,
    resident_limit: int | None = None,
) -> Iterable[dict[str, Any]]:
    """Projects Stanza surface tokens and words without synthesizing word offsets."""

    _validate_projection(projection)
    if profile not in ("tokenize", "morphology"):
        raise ValueError(f"unsupported extraction profile {profile!r}")
    tokenize_profile = profile == "tokenize"
    offsets = _utf8_boundaries(admitted_text)
    sentences = list(document.sentences)
    if segmentation == "input":
        if len(sentences) != 1:
            raise ValueError(
                "Stanza input segmentation must return exactly one sentence"
            )
        units: Iterable[tuple[int, int, Sequence[Any]]] = [
            (0, len(admitted_text), sentences[0].tokens)
        ]
    elif segmentation == "analyzer":
        units = (_sentence_unit(sentence) for sentence in sentences)
    else:
        raise ValueError(f"unsupported segmentation mode {segmentation!r}")

    for start_char, end_char, tokens in units:
        if not 0 <= start_char <= end_char <= len(admitted_text):
            raise ValueError("Stanza sentence range lies outside admitted text")
        surface_ranges: list[list[int]] = []
        word_ranges: list[list[int]] = []
        values: list[Any] = []
        word_count = 0
        prior_end = offsets[start_char]
        expanded = False
        resident_bytes = 128
        for source_token in tokens:
            token_start = _required_index(source_token.start_char, "token range start")
            token_end = _required_index(source_token.end_char, "token range end")
            if not start_char <= token_start < token_end <= end_char:
                raise ValueError("Stanza token range lies outside its sentence")
            byte_range = [offsets[token_start], offsets[token_end]]
            if byte_range[0] < prior_end:
                raise ValueError("Stanza token ranges overlap or decrease")
            prior_end = byte_range[1]
            source = admitted_text[token_start:token_end]
            if source_token.text != source:
                raise ValueError("Stanza surface token differs from its source range")
            words = list(source_token.words)
            if not words:
                raise ValueError("Stanza surface token has no aligned words")
            word_start = word_count
            if tokenize_profile:
                resident_bytes += 32 + _value_size(source)
                if resident_limit is not None and resident_bytes > resident_limit:
                    raise ValueError(
                        "Stanza adapter response sentence exceeds its residency bound"
                    )
                values.append(source)
                word_count += 1
            else:
                for syntax_word in words:
                    projected = _project_word(syntax_word, projection)
                    resident_bytes += 32 + sum(
                        _value_size(value) for value in projected
                    )
                    if resident_limit is not None and resident_bytes > resident_limit:
                        raise ValueError(
                            "Stanza adapter response sentence exceeds "
                            "its residency bound"
                        )
                    values.extend(projected)
                    word_count += 1
            word_ranges.append([word_start, word_count])
            surface_ranges.append(byte_range)
            expanded |= not tokenize_profile and (
                len(words) != 1 or words[0].text != source
            )

        alignment = (
            {"kind": "expanded", "word_ranges": word_ranges}
            if expanded
            else {"kind": "identity"}
        )
        yield {
            "source_range": [offsets[start_char], offsets[end_char]],
            "surface_ranges": surface_ranges,
            "alignment": alignment,
            "word_count": word_count,
            "values": values,
        }


def serve(
    stdin: BinaryIO,
    stdout: BinaryIO,
    *,
    resource_root: str,
    language: str,
    backend: Backend,
    batch_size: int,
    lock_digest: str,
    load_pipeline: PipelineLoader | None = None,
) -> None:
    """Runs one strict, long-lived Stanza morphology protocol process."""

    if batch_size != 1:
        raise ValueError("Stanza provider batch size must be one")
    handshake = RunHandshake.read(
        stdin,
        family="stanza",
        provider="Stanza",
        lock_digest=lock_digest,
        validate_projection=_validate_projection,
    )
    projection = handshake.projection
    profile = handshake.profile
    segmentation = handshake.segmentation
    if load_pipeline is None:
        handshake.verify_implementation(ADAPTER_SEMANTICS_REVISION)
        handshake.verify_resource_manifest(
            resource_manifest_digest(Path(resource_root), Path.cwd()), "resource root"
        )
    loader = load_pipeline or load_stanza_pipeline
    loaded = loader(resource_root, language, backend, profile, segmentation)
    if loaded.language != language:
        raise ValueError("loaded Stanza language differs from language_policy")
    handshake.write_ready(
        stdout,
        loaded,
        backend=backend,
        batch_size=batch_size,
        profile_name="Stanza profile",
    )

    validate_text = _validate_input_text if segmentation == "input" else None

    def write_batch(documents: list[dict[str, Any]], response: BatchResponse) -> None:
        for document in documents:
            text = document["text"]
            analyzed = loaded.pipeline(text)
            if getattr(analyzed, "text", text) != text:
                raise ValueError("Stanza changed the admitted document text")
            sentences = iter_analyzed_sentences(
                analyzed,
                text,
                projection,
                profile,
                segmentation,
                resident_limit=response.record_limit,
            )
            response.write_document(document["input_id"], sentences)

    serve_batches(
        stdin,
        stdout,
        handshake.limits,
        segmentation,
        write_batch,
        validate_text=validate_text,
    )


def _validate_input_text(text: str) -> None:
    if "\r" in text or "\n" in text:
        raise ValueError("Stanza input segmentation rejects CR or LF")


def load_stanza_pipeline(
    resource_root: str,
    language: str,
    backend: str,
    profile: str,
    segmentation: str,
) -> LoadedPipeline:
    stanza, torch, device, runtime_version, driver_version = _initialize_backend(
        backend
    )
    root = Path(resource_root).resolve(strict=True)
    model_profile = load_profile(root)
    selection_key = f"{profile}/{segmentation}"
    selection = model_profile["selections"].get(selection_key)
    if selection is None:
        raise ValueError(f"Stanza model does not provide {selection_key}")
    if language != model_profile["language"]:
        raise ValueError("requested Stanza language differs from model profile")
    pipeline = stanza.Pipeline(
        lang=language,
        dir=str(root),
        processors=",".join(selection["processors"]),
        package=selection["packages"],
        download_method=None,
        resources_filepath=str(root / "resources.json"),
        tokenize_no_ssplit=segmentation == "input",
        use_gpu=backend != "cpu",
        verbose=False,
    )
    if list(pipeline.processors) != selection["processors"]:
        raise ValueError("loaded Stanza processor closure differs from profile")
    schema = tuple(
        ProjectionAttribute(attribute["key"], attribute["kind"])
        for attribute in selection["schema"]
    )
    _validate_projection(schema)
    selection_hash = selection_digest(selection)
    return LoadedPipeline(
        pipeline=pipeline,
        runtime=_runtime_description(
            stanza.__version__,
            torch.__version__,
            backend,
            device,
            runtime_version,
            driver_version,
        ),
        language=model_profile["language"],
        boundary_policy=selection["boundary_policy"],
        schema=schema,
        component_closure=({"name": "stanza-profile", "digest": selection_hash},),
        output_config_digest=selection_hash,
    )


_SCALAR_KEYS = ("text", "lemma", "upos", "xpos")
_DEPENDENCY_KEYS = ("dep.head", "dep.rel")


def document_projection(keys: Sequence[str]) -> list[ProjectionAttribute]:
    """Returns `keys` as a canonical-order projection; raises for an unsupported key."""

    if isinstance(keys, str):
        raise TypeError("attributes must be a sequence of attribute names")

    def order(attribute: ProjectionAttribute) -> tuple[int, int, bytes]:
        if attribute.key in _SCALAR_KEYS:
            return 0, _SCALAR_KEYS.index(attribute.key), b""
        return (
            1 if attribute.key.startswith("feat.") else 2,
            0,
            attribute.key.encode("utf-8"),
        )

    projection = sorted(
        (
            ProjectionAttribute(
                key, "string_set" if key.startswith("feat.") else "scalar"
            )
            for key in keys
        ),
        key=order,
    )
    _validate_projection(projection)
    return projection


def iter_document_sentences(
    document: Any, projection: Sequence[ProjectionAttribute]
) -> Iterable[tuple[dict[str, Any], Any]]:
    """Pairs each analyzed sentence of a Stanza Document with its Stanza sentence."""

    if document.text is None:
        raise ValueError("Stanza document has no source text to align tokens with")
    records = iter_analyzed_sentences(
        document, document.text, projection, "morphology", "analyzer"
    )
    return zip(records, document.sentences, strict=True)


def _sentence_unit(sentence: Any) -> tuple[int, int, Sequence[Any]]:
    tokens = list(sentence.tokens)
    if not tokens:
        raise ValueError("Stanza returned an empty analyzer sentence")
    return (
        _required_index(tokens[0].start_char, "sentence range start"),
        _required_index(tokens[-1].end_char, "sentence range end"),
        tokens,
    )


def _project_word(
    syntax_word: Any, projection: Sequence[ProjectionAttribute]
) -> list[Any]:
    form = _optional_string(syntax_word.text, "word form")
    if form is None:
        raise ValueError("Stanza word form must be nonempty")
    scalar = {
        "text": form,
        "lemma": _optional_string(syntax_word.lemma, "lemma"),
        "upos": _optional_string(syntax_word.upos, "UPOS"),
        "xpos": _optional_string(syntax_word.xpos, "XPOS"),
    }
    if any(attribute.key in _DEPENDENCY_KEYS for attribute in projection):
        head = syntax_word.head
        if isinstance(head, bool) or not isinstance(head, int) or head < 0:
            raise ValueError("Stanza document has no dependency annotations")
        scalar["dep.head"] = str(head)
        scalar["dep.rel"] = _optional_string(syntax_word.deprel, "dependency relation")
    features = _parse_features(syntax_word.feats)
    return [
        scalar[attribute.key]
        if attribute.kind == "scalar"
        else features.get(attribute.key, [])
        for attribute in projection
    ]


def _parse_features(value: Any) -> dict[str, list[str]]:
    if value is None or value == "_" or value == "":
        return {}
    if not isinstance(value, str):
        raise ValueError("Stanza features must be a string or null")
    result: dict[str, list[str]] = {}
    for field in value.split("|"):
        name, separator, raw_members = field.partition("=")
        key = f"feat.{name}"
        if not separator or not _is_feature_key(key) or key in result:
            if name.split("[", 1)[0] not in BASE_UD_FEATURE_NAMES:
                continue
            raise ValueError("Stanza features are malformed or duplicated")
        members = raw_members.split(",")
        if any(not member for member in members):
            raise ValueError("Stanza feature sets contain an empty value")
        result[key] = sorted(set(members), key=lambda member: member.encode("utf-8"))
    return result


def _validate_projection(projection: Sequence[ProjectionAttribute]) -> None:
    if not projection or not any(attribute.key == "text" for attribute in projection):
        raise ValueError("Stanza projection must include text")
    keys: list[str] = []
    for attribute in projection:
        if attribute.key in _SCALAR_KEYS or attribute.key in _DEPENDENCY_KEYS:
            if attribute.kind != "scalar":
                raise ValueError("Stanza scalar projection has the wrong kind")
        elif not _is_feature_key(attribute.key) or attribute.kind != "string_set":
            raise ValueError("Stanza projection contains an unavailable key or kind")
        keys.append(attribute.key)
    if len(keys) != len(set(keys)):
        raise ValueError("Stanza projection contains duplicate keys")


def _utf8_boundaries(text: str) -> list[int]:
    offsets = [0]
    total = 0
    for character in text:
        total += len(character.encode("utf-8"))
        offsets.append(total)
    return offsets


def _required_index(value: Any, label: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise ValueError(f"Stanza {label} is invalid")
    return value


def _optional_string(value: Any, label: str) -> str | None:
    if value is None or value == "_" or value == "":
        return None
    if not isinstance(value, str):
        raise ValueError(f"Stanza {label} must be a string or null")
    return value


def _value_size(value: Any) -> int:
    if value is None:
        return 4
    if isinstance(value, str):
        return len(value.encode("utf-8")) + 16
    return 24 + sum(len(member.encode("utf-8")) + 16 for member in value)


def _accelerator_driver_version(backend: str) -> str:
    if backend == "rocm":
        get_version = ctypes.CDLL("libamdhip64.so").hipDriverGetVersion
    elif platform.system() == "Windows":
        get_version = ctypes.WinDLL("nvcuda.dll").cuDriverGetVersion
    else:
        get_version = ctypes.CDLL("libcuda.so.1").cuDriverGetVersion
    get_version.argtypes = [ctypes.POINTER(ctypes.c_int)]
    get_version.restype = ctypes.c_int
    version = ctypes.c_int()
    status = get_version(ctypes.byref(version))
    if status != 0 or version.value <= 0:
        raise RuntimeError(
            f"{backend} driver version probe failed with status {status}"
        )
    return str(version.value)


def _initialize_backend(
    backend: str,
) -> tuple[Any, Any, str | None, str | None, str | None]:
    if backend not in {"cpu", "cuda", "rocm"}:
        raise ValueError(f"unsupported backend {backend!r}")
    torch = importlib.import_module("torch")
    device = None
    runtime_version = None
    driver_version = None
    if backend in {"cuda", "rocm"}:
        if not torch.cuda.is_available():
            raise RuntimeError(f"{backend} backend requested but Torch found no GPU")
        if backend == "rocm" and not getattr(torch.version, "hip", None):
            raise RuntimeError("ROCm backend requires a HIP-enabled Torch build")
        if backend == "cuda" and not getattr(torch.version, "cuda", None):
            raise RuntimeError("CUDA backend requires a CUDA-enabled Torch build")
        runtime_version = str(
            torch.version.hip if backend == "rocm" else torch.version.cuda
        )
        driver_version = _accelerator_driver_version(backend)
        device = torch.cuda.get_device_name(0)
    stanza = importlib.import_module("stanza")
    return stanza, torch, device, runtime_version, driver_version


def _runtime_description(
    stanza_version: str,
    torch_version: str,
    backend: str,
    device: str | None,
    accelerator_runtime: str | None,
    accelerator_driver: str | None,
) -> str:
    parts = [
        f"python-{platform.python_version()}",
        f"stanza-{stanza_version}",
        f"torch-{torch_version}",
        f"backend-{backend}",
        f"host-{socket.gethostname()}",
        f"platform-{platform.platform()}",
    ]
    if device is not None:
        parts.append(f"device-{device}")
    if accelerator_runtime is not None:
        parts.append(f"accelerator-runtime-{accelerator_runtime}")
    if accelerator_driver is not None:
        parts.append(f"accelerator-driver-{accelerator_driver}")
    return "/".join(parts)
