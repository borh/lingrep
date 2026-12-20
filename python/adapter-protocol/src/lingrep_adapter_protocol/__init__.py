from __future__ import annotations

import json
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass
from typing import Any, BinaryIO, Literal

from .resources import adapter_semantics_digest

ValueKind = Literal["scalar", "string_set"]


@dataclass(frozen=True)
class ProjectionAttribute:
    key: str
    kind: ValueKind


@dataclass(frozen=True)
class LoadedPipeline:
    pipeline: Any
    runtime: str
    language: str
    boundary_policy: str
    schema: tuple[ProjectionAttribute, ...]
    component_closure: tuple[dict[str, str], ...]
    output_config_digest: str


@dataclass(frozen=True)
class RunHandshake:
    """Validated request header and the rules for acknowledging a loaded model."""

    _header: dict[str, Any]
    _provider: str
    _lock_digest: str
    projection: list[ProjectionAttribute]
    limits: Mapping[str, int]

    @classmethod
    def read(
        cls,
        stream: BinaryIO,
        *,
        family: str,
        provider: str,
        lock_digest: str,
        validate_projection: Callable[[Sequence[ProjectionAttribute]], None],
    ) -> RunHandshake:
        _validate_digest(lock_digest, "lock digest")
        first = _read_record(stream, 1 << 20)
        if first is None:
            raise ValueError("missing run_header")
        header, header_bytes = first
        projection = decode_header(
            header,
            header_bytes,
            family=family,
            provider=provider,
            validate_projection=validate_projection,
        )
        limits = header["protocol_limits"]
        if not _schema_fits(projection, limits):
            raise ValueError("projection exceeds its key count or byte bound")
        if header["profile"] == "tokenize" and projection != [
            ProjectionAttribute("text", "scalar")
        ]:
            raise ValueError(
                "tokenize profile supports only the scalar text projection"
            )
        if limits["max_record_bytes"] > 1 << 30:
            raise ValueError("max_record_bytes exceeds the adapter safety ceiling")
        return cls(header, provider, lock_digest, projection, limits)

    @property
    def profile(self) -> Literal["tokenize", "morphology"]:
        return self._header["profile"]

    @property
    def segmentation(self) -> Literal["input", "analyzer"]:
        return self._header["segmentation"]

    def verify_implementation(self, revision: str) -> None:
        if self._header["implementation_digest"] != adapter_semantics_digest(revision):
            raise ValueError(
                "run_header implementation digest does not match adapter semantics "
                f"{revision}; use the lingrep release that prepared this analyzer"
            )

    def verify_resource_manifest(self, digest: str, root_name: str) -> None:
        if self._header["resource_manifest_digest"] != digest:
            raise ValueError(
                f"{self._provider} {root_name} does not match the declared "
                "resource manifest"
            )

    def write_ready(
        self,
        stream: BinaryIO,
        loaded: LoadedPipeline,
        *,
        backend: str,
        batch_size: int,
        profile_name: str,
    ) -> None:
        header = self._header
        provider = self._provider
        if loaded.language != header["language_policy"]:
            raise ValueError(f"loaded {provider} language differs from language_policy")
        if loaded.boundary_policy != header["boundary_policy"]:
            raise ValueError(
                f"loaded {provider} boundary producer differs from boundary_policy"
            )
        expected_closure = [
            {
                "name": "adapter-command",
                "digest": _component_digest(header, "adapter-command"),
            },
            *loaded.component_closure,
        ]
        expected_closure.sort(key=lambda component: component["name"])
        if header["component_closure"] != expected_closure:
            raise ValueError(
                f"loaded {provider} component closure differs from run_header"
            )
        if header["output_config_digest"] != loaded.output_config_digest:
            raise ValueError(
                f"loaded {provider} output configuration differs from run_header"
            )
        if not _schema_fits(loaded.schema, self.limits):
            raise ValueError(
                f"produced {provider} schema exceeds its count or key byte bound"
            )
        produced_by_key = {attribute.key: attribute for attribute in loaded.schema}
        if any(
            produced_by_key.get(attribute.key) != attribute
            for attribute in self.projection
        ):
            raise ValueError(
                f"requested projection is unavailable from the {profile_name}"
            )
        ready = {
            "record": "run_ready",
            "run_id": header["run_id"],
            "family": header["family"],
            "profile": self.profile,
            "segmentation": self.segmentation,
            "normalization": header["normalization"],
            "language_policy": header["language_policy"],
            "boundary_policy": header["boundary_policy"],
            "implementation_digest": header["implementation_digest"],
            "resource_manifest_digest": header["resource_manifest_digest"],
            "projection_policy_digest": header["projection_policy_digest"],
            "alignment_policy_digest": header["alignment_policy_digest"],
            "component_closure": header["component_closure"],
            "output_config_digest": loaded.output_config_digest,
            "schema": [
                {"key": attribute.key, "kind": attribute.kind}
                for attribute in loaded.schema
            ],
            "returned_projection": header["projection"],
            "capabilities": [self.profile],
            "execution": {
                "backend": backend,
                "runtime": loaded.runtime,
                "lock_digest": self._lock_digest,
                "workers": 1,
                "batch_size": batch_size,
            },
        }
        _emit_record(stream, ready, self.limits["max_record_bytes"])


def _schema_fits(
    schema: Sequence[ProjectionAttribute], limits: Mapping[str, int]
) -> bool:
    return len(schema) <= limits["max_schema_keys"] and all(
        len(attribute.key.encode("utf-8")) <= limits["max_schema_key_bytes"]
        for attribute in schema
    )


def _decode_projection(value: Any) -> list[ProjectionAttribute]:
    if not isinstance(value, list):
        raise ValueError("run_header projection must be an array")
    projection = []
    for item in value:
        if not isinstance(item, dict) or set(item) != {"key", "kind"}:
            raise ValueError("projection entries must contain exactly key and kind")
        key = item["key"]
        kind = item["kind"]
        if not isinstance(key, str) or kind not in {"scalar", "string_set"}:
            raise ValueError("projection entry has an invalid key or kind")
        projection.append(ProjectionAttribute(key, kind))
    return projection


def decode_header(
    value: Mapping[str, Any],
    encoded_bytes: int,
    *,
    family: str,
    provider: str,
    validate_projection: Callable[[Sequence[ProjectionAttribute]], None],
) -> list[ProjectionAttribute]:
    if value.get("protocol") != "lingrep.external-morphology/v1":
        raise ValueError(f"unsupported protocol {value.get('protocol')!r}")
    required = {
        "record",
        "protocol",
        "run_id",
        "family",
        "profile",
        "segmentation",
        "normalization",
        "language_policy",
        "boundary_policy",
        "projection",
        "implementation_digest",
        "resource_manifest_digest",
        "projection_policy_digest",
        "alignment_policy_digest",
        "component_closure",
        "output_config_digest",
        "protocol_limits",
    }
    if set(value) != required:
        raise ValueError("run_header has the wrong shape")
    if value["record"] != "run_header":
        raise ValueError("first protocol record must be run_header")
    if value["family"] != family:
        raise ValueError(f"{provider} adapter requires the {family} analyzer family")
    if value["profile"] not in {"tokenize", "morphology"}:
        raise ValueError("unsupported extraction profile")
    if value["segmentation"] not in {"input", "analyzer"}:
        raise ValueError("unsupported segmentation mode")
    if value["normalization"] not in {"none", "nfc"}:
        raise ValueError(
            f"{provider} adapter received an unsupported normalization policy"
        )
    for name in ("run_id", "language_policy", "boundary_policy"):
        if not isinstance(value[name], str) or not value[name]:
            raise ValueError(f"run_header {name} must be a nonempty string")
    for name in (
        "implementation_digest",
        "resource_manifest_digest",
        "projection_policy_digest",
        "alignment_policy_digest",
        "output_config_digest",
    ):
        if not isinstance(value[name], str):
            raise ValueError(f"run_header {name} must be a digest string")
        _validate_digest(value[name], name)
    projection = _decode_projection(value["projection"])
    validate_projection(projection)
    limits = _decode_limits(value["protocol_limits"])
    if encoded_bytes > limits["max_record_bytes"]:
        raise ValueError("run_header exceeds its declared max_record_bytes")
    closure = value["component_closure"]
    if not isinstance(closure, list) or not closure:
        raise ValueError("component_closure must be a nonempty array")
    names = []
    for component in closure:
        if not isinstance(component, dict) or set(component) != {"name", "digest"}:
            raise ValueError("component_closure entry has the wrong shape")
        if not isinstance(component["name"], str) or not component["name"]:
            raise ValueError("component name must be nonempty")
        if not isinstance(component["digest"], str):
            raise ValueError("component digest must be a string")
        _validate_digest(component["digest"], "component digest")
        names.append(component["name"])
    if names != sorted(set(names)):
        raise ValueError("component_closure must be strictly name-ordered")
    if len(closure) > limits["max_schema_keys"] or any(
        len(name.encode("utf-8")) > limits["max_schema_key_bytes"] for name in names
    ):
        raise ValueError("component_closure exceeds its count or name byte bound")
    if any(
        len(value[name].encode("utf-8")) > limits["max_schema_key_bytes"]
        for name in ("run_id", "language_policy", "boundary_policy")
    ):
        raise ValueError("run identity or policy exceeds its byte bound")
    return projection


def _component_digest(header: Mapping[str, Any], name: str) -> str:
    for component in header["component_closure"]:
        if component.get("name") == name:
            return component["digest"]
    raise ValueError(f"run_header omits required component {name!r}")


def _decode_batch_begin(value: Mapping[str, Any]) -> tuple[int, int]:
    if set(value) != {"record", "batch_id", "document_count"}:
        raise ValueError("batch_begin has the wrong shape")
    if value["record"] != "batch_begin":
        raise ValueError("expected batch_begin at the run boundary")
    return _required_int(value, "batch_id"), _required_int(value, "document_count")


def _decode_document(value: Mapping[str, Any]) -> None:
    required = {
        "record",
        "batch_id",
        "document_ordinal",
        "input_id",
        "kind",
        "text",
        "provenance",
    }
    if set(value) != required or value["record"] != "document":
        raise ValueError("document has the wrong shape")
    for name in ("batch_id", "document_ordinal", "input_id"):
        _required_int(value, name)
    if value["kind"] not in {"sentence", "segment"} or not isinstance(
        value["text"], str
    ):
        raise ValueError("document kind or text has the wrong type")
    provenance = value["provenance"]
    required_provenance = {
        "source_identity",
        "document_identity",
        "paragraph_identity",
        "metadata_digest",
    }
    if not isinstance(provenance, dict) or set(provenance) != required_provenance:
        raise ValueError("document provenance has the wrong shape")
    for name in ("source_identity", "metadata_digest"):
        if not isinstance(provenance[name], str):
            raise ValueError("document provenance digest must be a string")
        _validate_digest(provenance[name], name)
    _required_int(provenance, "document_identity")
    if provenance["paragraph_identity"] is not None:
        _required_int(provenance, "paragraph_identity")


def _decode_batch_end(value: Mapping[str, Any]) -> int:
    if set(value) != {"record", "batch_id"} or value["record"] != "batch_end":
        raise ValueError("batch_end has the wrong shape")
    return _required_int(value, "batch_id")


def serve_batches(
    stdin: BinaryIO,
    stdout: BinaryIO,
    limits: Mapping[str, int],
    segmentation: str,
    write_batch: Callable[[list[dict[str, Any]], BatchResponse], None],
    *,
    validate_text: Callable[[str], None] | None = None,
) -> None:
    """Admit and finish one bounded batch before reading the next."""
    record_limit = limits["max_record_bytes"]
    request_limit = limits["max_request_batch_bytes"]
    expected_kind = "sentence" if segmentation == "input" else "segment"
    next_batch_id = 0
    last_input_id: int | None = None
    while True:
        begin_record = _read_record(stdin, record_limit)
        if begin_record is None:
            return
        begin, request_bytes = begin_record
        batch_id, document_count = _decode_batch_begin(begin)
        if batch_id != next_batch_id:
            raise ValueError("batch identities must be contiguous")
        if not 0 < document_count <= limits["max_documents_per_batch"]:
            raise ValueError("document count exceeds the protocol bound")

        documents = []
        for ordinal in range(document_count):
            document, encoded_bytes = _read_required_record(
                stdin, record_limit, "document"
            )
            request_bytes += encoded_bytes
            if request_bytes > request_limit:
                raise ValueError("request batch exceeds max_request_batch_bytes")
            _decode_document(document)
            if document["batch_id"] != batch_id:
                raise ValueError("document batch identity mismatch")
            if document["document_ordinal"] != ordinal:
                raise ValueError("document ordinals must be contiguous")
            input_id = document["input_id"]
            if last_input_id is not None and input_id <= last_input_id:
                raise ValueError("input identities must be globally increasing")
            last_input_id = input_id
            if document["kind"] != expected_kind:
                raise ValueError("document kind differs from segmentation mode")
            if validate_text is not None:
                validate_text(document["text"])
            documents.append(document)

        end, encoded_bytes = _read_required_record(stdin, record_limit, "batch_end")
        if request_bytes + encoded_bytes > request_limit:
            raise ValueError("request batch exceeds max_request_batch_bytes")
        if _decode_batch_end(end) != batch_id:
            raise ValueError("invalid batch_end record")

        response = BatchResponse(stdout, batch_id, limits)
        write_batch(documents, response)
        response.finish()
        next_batch_id += 1


class BatchResponse:
    """Write one response batch under its record and aggregate wire limits."""

    def __init__(
        self, stream: BinaryIO, batch_id: int, limits: Mapping[str, int]
    ) -> None:
        self._stream = stream
        self._batch_id = batch_id
        self._record_limit = limits["max_record_bytes"]
        self._remaining = limits["max_response_batch_bytes"]
        self._sentence_counts: list[int] = []

    @property
    def record_limit(self) -> int:
        return min(self._record_limit, self._remaining)

    def write_document(
        self, input_id: int, sentences: Iterable[Mapping[str, Any]]
    ) -> None:
        ordinal = len(self._sentence_counts)
        count = 0
        for count, sentence in enumerate(sentences, 1):
            self._remaining -= _emit_record(
                self._stream,
                {
                    "record": "sentence",
                    "batch_id": self._batch_id,
                    "document_ordinal": ordinal,
                    "input_id": input_id,
                    "sentence_ordinal": count - 1,
                    **sentence,
                    "warnings": [],
                },
                self.record_limit,
            )
        self._sentence_counts.append(count)

    def finish(self) -> None:
        _emit_record(
            self._stream,
            {
                "record": "batch_complete",
                "batch_id": self._batch_id,
                "sentence_counts": self._sentence_counts,
            },
            self.record_limit,
        )


def _decode_limits(value: Any) -> dict[str, int]:
    required = {
        "max_record_bytes",
        "max_request_batch_bytes",
        "max_response_batch_bytes",
        "max_documents_per_batch",
        "max_schema_keys",
        "max_schema_key_bytes",
        "max_warnings_per_sentence",
        "max_warning_message_bytes",
        "max_stderr_tail_bytes",
    }
    if not isinstance(value, dict) or set(value) != required:
        raise ValueError("run_header protocol_limits has the wrong shape")
    if any(type(value[name]) is not int or value[name] <= 0 for name in required):
        raise ValueError("protocol limits must be positive integers")
    return value


def _validate_digest(value: str, label: str) -> None:
    if len(value) != 64:
        raise ValueError(f"{label} must contain 32 hexadecimal bytes")
    try:
        bytes.fromhex(value)
    except ValueError as error:
        raise ValueError(f"{label} must contain 32 hexadecimal bytes") from error


def _required_int(record: Mapping[str, Any], key: str) -> int:
    value = record.get(key)
    if type(value) is not int or value < 0:
        raise ValueError(f"protocol field {key!r} must be a nonnegative integer")
    return value


def _read_required_record(
    stream: BinaryIO, limit: int, expected: str
) -> tuple[dict[str, Any], int]:
    record = _read_record(stream, limit)
    if record is None:
        raise ValueError(f"premature EOF while reading {expected}")
    return record


def _read_record(stream: BinaryIO, limit: int) -> tuple[dict[str, Any], int] | None:
    encoded = stream.readline(limit + 1)
    if not encoded:
        return None
    if len(encoded) > limit or not encoded.endswith(b"\n"):
        raise ValueError("protocol record exceeds its bound or lacks LF framing")
    if encoded.endswith(b"\r\n"):
        raise ValueError("CRLF protocol records are not admitted")
    try:
        value = json.loads(
            encoded[:-1].decode("utf-8"), object_pairs_hook=_unique_object
        )
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise ValueError(f"invalid protocol JSON: {error}") from error
    if not isinstance(value, dict):
        raise ValueError("protocol record must be a JSON object")
    return value, len(encoded)


def _unique_object(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    value = {}
    for key, item in pairs:
        if key in value:
            raise ValueError(f"duplicate JSON key {key!r}")
        value[key] = item
    return value


def _emit_record(stream: BinaryIO, record: Mapping[str, Any], limit: int) -> int:
    encoded = _encode_record(record, limit)
    _write_record(stream, encoded)
    return len(encoded)


def _encode_record(record: Mapping[str, Any], limit: int) -> bytes:
    if limit <= 0:
        raise ValueError("adapter response batch has no remaining byte capacity")
    _validate_json_string_allocations(record, limit)
    encoded = bytearray()
    encoder = json.JSONEncoder(
        ensure_ascii=False, separators=(",", ":"), allow_nan=False
    )
    for chunk in encoder.iterencode(record):
        for start in range(0, len(chunk), 4096):
            part = chunk[start : start + 4096].encode("utf-8")
            if len(encoded) + len(part) + 1 > limit:
                raise ValueError("adapter response exceeds its remaining wire bound")
            encoded.extend(part)
    encoded.append(0x0A)
    return bytes(encoded)


def _write_record(stream: BinaryIO, encoded: bytes) -> None:
    stream.write(encoded)
    stream.flush()


def _json_string_size(value: str) -> int:
    size = 2
    for character in value:
        codepoint = ord(character)
        if character in {'"', "\\", "\b", "\f", "\n", "\r", "\t"}:
            size += 2
        elif codepoint < 0x20:
            size += 6
        else:
            size += len(character.encode("utf-8"))
    return size


def _validate_json_string_allocations(value: Any, limit: int) -> None:
    if isinstance(value, str):
        if _json_string_size(value) > limit:
            raise ValueError("adapter response string exceeds its remaining wire bound")
    elif isinstance(value, Mapping):
        for key, item in value.items():
            _validate_json_string_allocations(key, limit)
            _validate_json_string_allocations(item, limit)
    elif isinstance(value, Sequence) and not isinstance(value, (bytes, bytearray)):
        for item in value:
            _validate_json_string_allocations(item, limit)
