from __future__ import annotations

import importlib
import importlib.metadata
import platform
import socket
from collections.abc import Callable, Iterable, Mapping, Sequence
from pathlib import Path
from typing import (
    Any,
    BinaryIO,
    Literal,
    Protocol,
)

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
    BUNSETU_KEY,
    BUNSETU_PHRASE_KEY,
    admit_saved_transformers,
    digest_json,
    load_profile,
    resource_manifest_digest,
    selection_digest,
)

# Identifies this adapter's token output for a given model and runtime, and is
# mirrored by SPACY_ADAPTER_SEMANTICS_REVISION in lingrep-core's
# execution/external_process.rs. Replace both when the output changes.
ADAPTER_SEMANTICS_REVISION = "lingrep.spacy-adapter/v2"

ValueKind = Literal["scalar", "string_set"]
Segmentation = Literal["input", "analyzer"]
Backend = Literal["cpu", "cuda", "rocm", "mps"]
PipelineLoader = Callable[[str, str, str, str], "LoadedPipeline"]

PORTABLE_KEYS = ("text", "lemma", "norm", "upos", "xpos")
DEPENDENCY_KEYS = ("dep.head", "dep.rel", "dep.enhanced")

# UD v2 feature names accepted by the adapter. This is the base-name inventory
# in UniversalDependencies/docs `_u-feat` at 26c65669, plus `Variant`, which is
# retained in language feature inventories. Hyphenated relationship suffixes
# in the documentation are represented by spaCy as layers (for example,
# `Gender[psor]`) and therefore share their base entry here. Names outside this
# pinned registry remain visible under the provider namespace.
UD_FEATURE_NAMES = frozenset(
    {
        "Abbr",
        "AdpType",
        "AdvType",
        "Animacy",
        "Aspect",
        "Case",
        "Clusivity",
        "ConjType",
        "Definite",
        "Degree",
        "Deixis",
        "DeixisRef",
        "Echo",
        "Evident",
        "ExtPos",
        "Foreign",
        "Gender",
        "Hyph",
        "Mood",
        "NameType",
        "NounClass",
        "NounType",
        "Number",
        "NumForm",
        "NumType",
        "PartType",
        "Person",
        "Polarity",
        "Polite",
        "Poss",
        "PrepCase",
        "PronType",
        "PunctSide",
        "PunctType",
        "Reflex",
        "Style",
        "Subcat",
        "Tense",
        "Typo",
        "Variant",
        "VerbForm",
        "VerbType",
        "Voice",
    }
)


class MorphLike(Protocol):
    def to_dict(self) -> Mapping[str, Any]: ...


class TokenLike(Protocol):
    i: int
    text: str
    idx: int
    lemma_: str
    norm_: str
    pos_: str
    tag_: str
    morph: MorphLike
    is_space: bool
    dep_: str
    head: TokenLike


class SpanLike(Protocol):
    start_char: int
    end_char: int

    def __iter__(self) -> Iterable[TokenLike]: ...


class DocLike(Protocol):
    text: str
    sents: Iterable[SpanLike]

    def __iter__(self) -> Iterable[TokenLike]: ...


def morph_attribute_key(name: str) -> str:
    """Maps one spaCy morphology field into the canonical V8 namespace."""

    base, layer = _split_layer(name)
    if base in UD_FEATURE_NAMES:
        return f"feat.{base}{f'[{layer}]' if layer is not None else ''}"
    if layer is not None or not name or not name.isascii() or not name.isalnum():
        raise ValueError(
            f"spaCy morphology name {name!r} has no canonical provider key"
        )
    return f"spacy.morph.{name.lower()}"


def analyze_document(
    doc: DocLike,
    projection: Sequence[ProjectionAttribute],
    segmentation: Segmentation,
) -> list[dict[str, Any]]:
    """Projects one already-created spaCy document into protocol sentences."""

    return list(iter_analyzed_sentences(doc, projection, segmentation))


def iter_analyzed_sentences(
    doc: DocLike,
    projection: Sequence[ProjectionAttribute],
    segmentation: Segmentation,
    resident_limit: int | None = None,
) -> Iterable[dict[str, Any]]:
    """Yields mapped sentences without retaining a document-sized result list."""

    _validate_projection(projection)
    offsets = _utf8_boundaries(doc.text)
    text_length = len(offsets) - 1
    if segmentation == "input":
        units: Iterable[tuple[int, int, Iterable[TokenLike]]] = [
            (0, text_length, doc)
        ]
    elif segmentation == "analyzer":
        units = (
            (sentence.start_char, sentence.end_char, sentence) for sentence in doc.sents
        )
    else:
        raise ValueError(f"unsupported segmentation mode {segmentation!r}")

    for start_char, end_char, tokens in units:
        if not 0 <= start_char <= end_char <= text_length:
            raise ValueError("spaCy sentence range lies outside the admitted text")
        surface_ranges = []
        values: list[Any] = []
        word_count = 0
        resident_bytes = 128
        prior_end = offsets[start_char]
        dependency_requested = any(
            attribute.key.startswith("dep.") for attribute in projection
        )
        word_ids = {}
        if dependency_requested:
            for token in tokens:
                if not token.is_space:
                    word_ids[token.i] = len(word_ids) + 1
        boundary_requested = any(
            attribute.key == BUNSETU_KEY for attribute in projection
        )
        pending_boundary = False
        for token in tokens:
            if token.is_space:
                if boundary_requested:
                    from ginza import bunsetu_bi_label

                    pending_boundary |= bunsetu_bi_label(token) == "B"
                continue
            token_end = token.idx + len(token.text)
            if not start_char <= token.idx <= token_end <= end_char:
                raise ValueError("spaCy token range lies outside its sentence")
            byte_range = [offsets[token.idx], offsets[token_end]]
            if byte_range[0] < prior_end:
                raise ValueError("spaCy token ranges overlap or decrease")
            prior_end = byte_range[1]
            projected = _project_token(token, projection, word_ids, pending_boundary)
            pending_boundary = False
            resident_bytes += 32 + sum(_json_value_size(value) for value in projected)
            if resident_limit is not None and resident_bytes > resident_limit:
                raise ValueError(
                    "adapter response sentence exceeds its residency bound"
                )
            surface_ranges.append(byte_range)
            values.extend(projected)
            word_count += 1
        yield {
            "source_range": [offsets[start_char], offsets[end_char]],
            "surface_ranges": surface_ranges,
            "alignment": {"kind": "identity"},
            "word_count": word_count,
            "values": values,
        }


def document_projection(keys: Sequence[str]) -> list[ProjectionAttribute]:
    """Returns `keys` as a canonical-order projection; raises for an unsupported key."""

    if isinstance(keys, str):
        raise TypeError("attributes must be a sequence of attribute names")
    projection = sorted(
        (
            ProjectionAttribute(
                key,
                "string_set"
                if key == "dep.enhanced" or key.startswith(("feat.", "spacy.morph."))
                else "scalar",
            )
            for key in keys
        ),
        key=lambda attribute: _projection_order(attribute.key),
    )
    _validate_projection(projection)
    return projection


def iter_document_sentences(
    doc: Any, projection: Sequence[ProjectionAttribute]
) -> Iterable[tuple[dict[str, Any], list[int]]]:
    """Pairs each sentence of an annotated Doc with the Doc indices of its words.

    Sentences follow the Doc's sentence boundaries when it has them and are the
    whole Doc otherwise. Whitespace tokens are not words.
    """

    if any(
        attribute.key.startswith("dep.") for attribute in projection
    ) and not doc.has_annotation("DEP"):
        raise ValueError("spaCy document has no dependency annotations")
    segmented = len(doc) > 0 and doc.has_annotation("SENT_START")
    sources = doc.sents if segmented else [doc]
    records = iter_analyzed_sentences(
        doc, projection, "analyzer" if segmented else "input"
    )
    for source, record in zip(sources, records, strict=True):
        yield record, [token.i for token in source if not token.is_space]


def serve(
    stdin: BinaryIO,
    stdout: BinaryIO,
    *,
    model_root: str,
    backend: Backend,
    batch_size: int,
    lock_digest: str,
    load_pipeline: PipelineLoader | None = None,
) -> None:
    """Runs one strict, long-lived morphology protocol process."""

    if batch_size <= 0:
        raise ValueError("batch size must be positive")
    handshake = RunHandshake.read(
        stdin,
        family="external",
        provider="spaCy",
        lock_digest=lock_digest,
        validate_projection=_validate_projection,
    )
    projection = handshake.projection
    profile = handshake.profile
    segmentation = handshake.segmentation
    if load_pipeline is None:
        handshake.verify_implementation(ADAPTER_SEMANTICS_REVISION)
        handshake.verify_resource_manifest(
            resource_manifest_digest(Path(model_root), Path.cwd()), "model root"
        )
    loader = load_pipeline or load_spacy_pipeline
    loaded = loader(model_root, backend, profile, segmentation)
    handshake.write_ready(
        stdout,
        loaded,
        backend=backend,
        batch_size=batch_size,
        profile_name="spaCy model profile",
    )
    pipeline = loaded.pipeline

    def write_batch(documents: list[dict[str, Any]], response: BatchResponse) -> None:
        texts = [document["text"] for document in documents]
        docs = pipeline.pipe(texts, batch_size=batch_size)
        for document, doc in zip(documents, docs, strict=True):
            if doc.text != document["text"]:
                raise ValueError("spaCy changed the admitted document text")
            sentences = iter_analyzed_sentences(
                doc, projection, segmentation, response.record_limit
            )
            response.write_document(document["input_id"], sentences)

    serve_batches(stdin, stdout, handshake.limits, segmentation, write_batch)


def load_spacy_pipeline(
    model_root: str,
    backend: str,
    profile: str,
    segmentation: str,
) -> LoadedPipeline:
    """Loads one caller-selected model with explicit backend requirements."""

    (
        spacy,
        device,
        accelerator_runtime,
        accelerator_driver,
        torch_build,
        cupy_distribution,
    ) = initialize_spacy_backend(backend)
    root = Path(model_root).resolve(strict=True)
    model_profile = load_profile(root)
    selection_key = f"{profile}/{segmentation}"
    selection = model_profile["selections"].get(selection_key)
    if selection is None:
        raise ValueError(f"spaCy model does not provide {selection_key}")
    config = spacy.util.load_config(root / "config.cfg")
    admit_saved_transformers(config)
    all_components = list(config["nlp"]["pipeline"])
    selected = [component["name"] for component in selection["components"]]
    pipeline = spacy.load(
        root, exclude=[name for name in all_components if name not in selected]
    )
    if pipeline.lang != model_profile["language"] or pipeline.pipe_names != selected:
        raise ValueError(
            "loaded spaCy language or component order differs from profile"
        )
    tokenizer_config = _plain_config(pipeline.config["nlp"].get("tokenizer", {}))
    if digest_json(tokenizer_config) != selection["tokenizer_config_digest"]:
        raise ValueError("loaded spaCy tokenizer configuration differs from profile")
    for expected in selection["components"]:
        actual = _plain_config(pipeline.config["components"][expected["name"]])
        if (
            actual.get("factory") != expected["factory"]
            or digest_json(actual) != expected["config_digest"]
        ):
            raise ValueError(
                "loaded spaCy component configuration differs from profile"
            )
    schema = tuple(
        ProjectionAttribute(attribute["key"], attribute["kind"])
        for attribute in selection["schema"]
    )
    _validate_projection(schema)
    selection_hash = selection_digest(selection)
    runtime = _runtime_description(
        spacy.__version__,
        backend,
        device,
        accelerator_runtime,
        accelerator_driver,
        torch_build,
        cupy_distribution,
    )
    return LoadedPipeline(
        pipeline=pipeline,
        runtime=runtime,
        language=model_profile["language"],
        boundary_policy=selection["boundary_policy"],
        schema=schema,
        component_closure=({"name": "spacy-profile", "digest": selection_hash},),
        output_config_digest=selection_hash,
    )


def _torch_mps_available() -> bool:
    try:
        torch = importlib.import_module("torch")
    except ImportError:
        return False
    return bool(torch.backends.mps.is_available())


def default_spacy_backend(
    system: str,
    machine: str,
    mps_available: Callable[[], bool] = _torch_mps_available,
) -> Backend:
    """Returns the backend setup seals when `--backend` is not given.

    `system` and `machine` are `platform.system()` and `platform.machine()`.
    """

    if system == "Darwin" and machine == "arm64" and mps_available():
        return "mps"
    return "cpu"


def initialize_spacy_backend(
    backend: str,
) -> tuple[Any, str | None, str | None, str | None, str | None, str | None]:
    if backend not in {"cpu", "cuda", "rocm", "mps"}:
        raise ValueError(f"unsupported backend {backend!r}")
    device = None
    accelerator_runtime = None
    accelerator_driver = None
    torch_build = None
    cupy_distribution = None
    if backend in {"cuda", "rocm"}:
        torch = importlib.import_module("torch")
        if not torch.cuda.is_available():
            raise RuntimeError(f"{backend} backend requested but Torch found no GPU")
        if backend == "rocm" and not getattr(torch.version, "hip", None):
            raise RuntimeError("ROCm backend requires a HIP-enabled Torch build")
        if backend == "cuda" and not getattr(torch.version, "cuda", None):
            raise RuntimeError("CUDA backend requires a CUDA-enabled Torch build")
        cupy = importlib.import_module("cupy")
        cupy_runtime = cupy.cuda.runtime
        if backend == "rocm" and not cupy_runtime.is_hip:
            raise RuntimeError("ROCm backend requires a HIP-enabled CuPy build")
        if backend == "cuda" and cupy_runtime.is_hip:
            raise RuntimeError("CUDA backend requires a CUDA-enabled CuPy build")
        if cupy_runtime.getDeviceCount() < 1:
            raise RuntimeError(f"{backend} backend requested but CuPy found no GPU")
        accelerator_runtime = str(cupy_runtime.runtimeGetVersion())
        accelerator_driver = str(cupy_runtime.driverGetVersion())
        torch_build = str(
            torch.version.hip if backend == "rocm" else torch.version.cuda
        )
        cupy_distribution = "cupy-rocm-7-0" if backend == "rocm" else "cupy-cuda12x"
        device = torch.cuda.get_device_name(0)
    if backend == "mps" and not _torch_mps_available():
        raise RuntimeError("mps backend requires Torch with an available MPS device")
    spacy = importlib.import_module("spacy")
    if backend != "cpu":
        spacy.require_gpu(0)
    return (
        spacy,
        device,
        accelerator_runtime,
        accelerator_driver,
        torch_build,
        cupy_distribution,
    )


def _split_layer(name: str) -> tuple[str, str | None]:
    if "[" not in name:
        return name, None
    base, suffix = name.split("[", 1)
    if not suffix.endswith("]") or suffix.count("]") != 1:
        raise ValueError(f"malformed layered morphology name {name!r}")
    layer = suffix[:-1]
    if not layer or not layer.isascii() or not layer.isalnum() or not layer.islower():
        raise ValueError(f"malformed layered morphology name {name!r}")
    return base, layer


def _utf8_boundaries(text: str) -> list[int]:
    boundaries = [0]
    total = 0
    for character in text:
        total += len(character.encode("utf-8"))
        boundaries.append(total)
    return boundaries


def _validate_projection(projection: Sequence[ProjectionAttribute]) -> None:
    if not projection:
        raise ValueError("projection must not be empty")
    seen: set[str] = set()
    for attribute in projection:
        if attribute.key in seen:
            raise ValueError(f"duplicate projection key {attribute.key!r}")
        seen.add(attribute.key)
        expected: ValueKind
        if attribute.key in PORTABLE_KEYS or attribute.key in (
            "dep.head",
            "dep.rel",
            BUNSETU_KEY,
            BUNSETU_PHRASE_KEY,
        ):
            expected = "scalar"
        elif attribute.key == "dep.enhanced" or attribute.key.startswith(
            ("feat.", "spacy.morph.")
        ):
            expected = "string_set"
        else:
            raise ValueError(f"unsupported spaCy projection key {attribute.key!r}")
        if attribute.kind != expected:
            raise ValueError(
                f"projection key {attribute.key!r} must have {expected} kind"
            )
        if attribute.key.startswith("feat."):
            base, _ = _split_layer(attribute.key.removeprefix("feat."))
            if base not in UD_FEATURE_NAMES:
                raise ValueError(f"unsupported UD feature key {attribute.key!r}")
        if attribute.key.startswith("spacy.morph."):
            provider_name = attribute.key.removeprefix("spacy.morph.")
            if (
                not provider_name
                or not provider_name.isascii()
                or not provider_name.isalnum()
                or not provider_name.islower()
            ):
                raise ValueError(f"noncanonical spaCy provider key {attribute.key!r}")
    canonical = sorted(
        projection, key=lambda attribute: _projection_order(attribute.key)
    )
    if list(projection) != canonical:
        raise ValueError("projection keys are not in canonical V8 order")


def _projection_order(key: str) -> tuple[int, int, bytes]:
    if key in PORTABLE_KEYS:
        return 0, PORTABLE_KEYS.index(key), b""
    if key.startswith("feat."):
        return 1, 0, key.encode("utf-8")
    return 2, 0, key.encode("utf-8")


def _project_token(
    token: TokenLike,
    projection: Sequence[ProjectionAttribute],
    word_ids: Mapping[int, int],
    pending_boundary: bool,
) -> list[Any]:
    morphology = _canonical_morphology(token.morph.to_dict())
    scalar = {
        "text": token.text,
        "lemma": token.lemma_ or None,
        "norm": token.norm_ or None,
        "upos": token.pos_ or None,
        "xpos": token.tag_ or None,
    }
    if any(attribute.key.startswith("dep.") for attribute in projection):
        scalar["dep.head"] = (
            "0"
            if token.head.i == token.i
            else str(word_ids[token.head.i])
            if token.head.i in word_ids
            else None
        )
        scalar["dep.rel"] = token.dep_.lower() or None
        morphology["dep.enhanced"] = []
    if any(attribute.key == BUNSETU_KEY for attribute in projection):
        from ginza import bunsetu_bi_label

        scalar[BUNSETU_KEY] = "B" if pending_boundary else bunsetu_bi_label(token)
    if any(attribute.key == BUNSETU_PHRASE_KEY for attribute in projection):
        from ginza import bunsetu_phrase_span, is_bunsetu_head

        scalar[BUNSETU_PHRASE_KEY] = (
            bunsetu_phrase_span(token).label_ if is_bunsetu_head(token) else None
        )
    return [
        scalar[attribute.key]
        if attribute.kind == "scalar"
        else morphology.get(attribute.key, [])
        for attribute in projection
    ]


def _canonical_morphology(values: Mapping[str, Any]) -> dict[str, list[str]]:
    canonical: dict[str, list[str]] = {}
    owners: dict[str, str] = {}
    for source_name, raw_values in values.items():
        key = morph_attribute_key(source_name)
        if key in owners and owners[key] != source_name:
            raise ValueError(
                f"spaCy morphology names {owners[key]!r} and {source_name!r} collide"
            )
        owners[key] = source_name
        if isinstance(raw_values, str) and key.startswith("feat."):
            members = raw_values.split(",") if raw_values else []
        elif isinstance(raw_values, str):
            members = [raw_values] if raw_values else []
        else:
            members = list(raw_values or [])
        if any(not isinstance(member, str) or not member for member in members):
            raise ValueError(f"morphology values for {source_name!r} must be strings")
        canonical[key] = sorted(set(members), key=lambda member: member.encode("utf-8"))
    return canonical


def _runtime_description(
    spacy_version: str,
    backend: str,
    device: str | None,
    accelerator_runtime: str | None = None,
    accelerator_driver: str | None = None,
    torch_build: str | None = None,
    cupy_distribution: str | None = None,
) -> str:
    parts = [f"python-{platform.python_version()}", f"spacy-{spacy_version}"]
    for distribution in (
        "ginza",
        "ja-ginza",
        "ja-ginza-electra",
        "ja-ginza-bert-large",
        "torch",
        cupy_distribution,
    ):
        if distribution is None:
            continue
        try:
            version = importlib.metadata.version(distribution)
        except importlib.metadata.PackageNotFoundError:
            continue
        parts.append(f"{distribution}-{version}")
    parts.append(f"backend-{backend}")
    parts.append(f"host-{socket.gethostname()}")
    parts.append(f"platform-{platform.platform()}")
    if device is not None:
        parts.append(f"device-{device}")
    if accelerator_runtime is not None:
        parts.append(f"accelerator-runtime-{accelerator_runtime}")
    if accelerator_driver is not None:
        parts.append(f"accelerator-driver-{accelerator_driver}")
    if torch_build is not None:
        parts.append(f"torch-build-{torch_build}")
    return "/".join(parts)


def _plain_config(value: Any) -> Any:
    if isinstance(value, Mapping):
        return {str(key): _plain_config(item) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [_plain_config(item) for item in value]
    return value


def _json_value_size(value: Any) -> int:
    if value is None:
        return 4
    if isinstance(value, str):
        return _json_string_size(value)
    if isinstance(value, list):
        return 2 + sum(_json_value_size(item) + 1 for item in value)
    if isinstance(value, (int, bool)):
        return 24
    raise ValueError("unsupported protocol JSON value")
