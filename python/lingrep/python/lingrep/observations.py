"""Sentence-local observations and joins over lingrep query records."""

from __future__ import annotations

import json
import math
from collections.abc import Iterable, Iterator, Mapping, Sequence
from dataclasses import asdict, dataclass
from itertools import groupby, islice
from typing import Any


@dataclass(frozen=True)
class Identity:
    source: str
    analysis: str

    def __post_init__(self) -> None:
        if not all(isinstance(v, str) and v for v in (self.source, self.analysis)):
            raise ValueError("a known source and analysis identity are required")

    @classmethod
    def from_event(cls, data: Mapping[str, Any]) -> Identity:
        return cls(data.get("source_identity", ""), data.get("analysis_identity", ""))

    def token(self, sentence: int, index: int) -> Address:
        return Address(self, sentence, index, index + 1)

    def _verify(self, row: Mapping[str, Any]) -> None:
        if ("source_identity" in row or "analysis_identity" in row) and Identity.from_event(row) != self:
            raise ValueError("coordinate identity mismatch")

    def address(self, row: Mapping[str, Any]) -> Address:
        self._verify(row)
        return Address(self, row["corpus_sentence_ordinal"], row["span"]["start"], row["span"]["end"])

    def occurrence(self, row: Mapping[str, Any], run: Mapping[str, Any]) -> tuple[Address, str, int]:
        self._verify(run)
        if row.get("run_id", run["run_id"]) != run["run_id"]:
            raise ValueError("run identity mismatch")
        return self.address(row), run["run_id"], row["sequence"]


@dataclass(frozen=True)
class Address:
    identity: Identity
    sentence: int
    start: int
    end: int

    def __post_init__(self) -> None:
        if (
            not isinstance(self.identity, Identity)
            or self.start == self.end
            or any(type(i) is not int or i < 0 for i in (self.sentence, self.start, self.end))
            or self.start > self.end
        ):
            raise ValueError("expected a nonempty half-open token span")

    @classmethod
    def from_dict(cls, row: Mapping[str, Any]) -> Address:
        return cls(Identity(**row["identity"]), row["sentence"], row["start"], row["end"])


class Alignment:
    """Exact projection between two tokenizations of the same source sentence."""

    def __init__(
        self, source: Identity, target: Identity, sentence: int, left: Sequence[str], right: Sequence[str]
    ) -> None:
        if source.source != target.source:
            raise ValueError("different source identities")
        for tokens in (left, right):
            if isinstance(tokens, str) or not tokens or not all(isinstance(t, str) and t for t in tokens):
                raise ValueError("expected nonempty token surfaces")
        if "".join(left) != "".join(right):
            raise ValueError("unaligned sentences or different token surfaces")
        self.source, self.target, self.sentence = source, target, sentence
        self.left, self.right = tuple(left), tuple(right)
        self._offsets = [0]
        for token in left:
            self._offsets.append(self._offsets[-1] + len(token))
        self._indices = {0: 0}
        offset = 0
        for index, token in enumerate(right, 1):
            offset += len(token)
            self._indices[offset] = index

    def reverse(self) -> Alignment:
        return Alignment(self.target, self.source, self.sentence, self.right, self.left)

    def project(self, span: Address) -> Address:
        if (span.identity, span.sentence) != (self.source, self.sentence) or span.end > len(self.left):
            raise ValueError("span outside this alignment")
        try:
            start, end = (self._indices[self._offsets[i]] for i in (span.start, span.end))
        except KeyError as exc:
            raise ValueError("ambiguous span boundary inside a target token") from exc
        return Address(self.target, self.sentence, start, end)


@dataclass(frozen=True)
class Annotation:
    span: Address
    name: str
    value: str | int | float
    target: Address | None = None

    def __post_init__(self) -> None:
        if not isinstance(self.name, str) or not self.name or not isinstance(self.span, Address):
            raise ValueError("annotation requires a name and span")
        if type(self.value) not in (str, float, int) or (
            isinstance(self.value, float) and not math.isfinite(self.value)
        ):
            raise ValueError("expected a string or finite score")
        if self.target is not None and self.target.identity != self.span.identity:
            raise ValueError("relation crosses analyses")

    def as_dict(self) -> dict[str, Any]:
        return asdict(self)

    @classmethod
    def from_dict(cls, row: Mapping[str, Any]) -> Annotation:
        target = row.get("target")
        return cls(
            Address.from_dict(row["span"]),
            row["name"],
            row["value"],
            None if target is None else Address.from_dict(target),
        )


def join_annotations(
    spans: Iterable[Address], annotations: Iterable[Annotation], identity: Identity
) -> Iterator[tuple[Address, list[Annotation]]]:
    """Left join sorted spans and annotations by exact address, one sentence at a time."""
    groups = groupby(annotations, key=lambda a: a.span.sentence)
    previous = -1

    def advance() -> tuple[int, dict[Address, list[Annotation]]] | None:
        nonlocal previous
        group = next(groups, None)
        if group is None:
            return None
        sentence, items = group
        if sentence <= previous:
            raise ValueError("annotations out of sentence order")
        previous = sentence
        index: dict[Address, list[Annotation]] = {}
        for item in items:
            if item.span.identity != identity:
                raise ValueError("annotation identity mismatch")
            index.setdefault(item.span, []).append(item)
        return sentence, index

    current = advance()
    last = -1
    for span in spans:
        if span.identity != identity or span.sentence < last:
            raise ValueError("span identity mismatch or out of sentence order")
        last = span.sentence
        while current and current[0] < last:
            current = advance()
        yield span, current[1].get(span, []) if current and current[0] == last else []
    while current:
        current = advance()


def observations(
    rows: Iterable[Mapping[str, Any]], unit: str, features: Sequence[str]
) -> Iterator[dict[str, Any]]:
    """Count distinct contained feature spans in each distinct eligible unit."""
    if not unit or not features or isinstance(features, str) or len(features) != len(set(features)):
        raise ValueError("expected a unit and distinct feature names")
    last = -1
    origin = None
    for ordinal, sentence in groupby(rows, key=lambda r: r["corpus_sentence_ordinal"]):
        if ordinal <= last:
            raise ValueError("out of sentence order")
        last = ordinal
        hits: dict[str, set[tuple[int, int]]] = {name: set() for name in features}
        units: dict[tuple[int, int], Mapping[str, Any]] = {}
        for row in sentence:
            keys = tuple(row.get(k) for k in ("source_identity", "analysis_identity", "run_id"))
            if origin is None:
                origin = keys
            elif origin != keys:
                raise ValueError("rows come from different analyses or runs")
            name = row.get("definition")
            if not name:
                raise ValueError("authored definition missing, rerun with a current ling")
            span = row["span"]["start"], row["span"]["end"]
            if name == unit:
                units.setdefault(span, row)
            if name in hits:
                hits[name].add(span)
        for (start, end), row in sorted(units.items()):
            counts = {key: sum(start <= a and b <= end for a, b in spans) for key, spans in hits.items()}
            metadata = {
                key: row[key]
                for key in ("source_identity", "analysis_identity", "run_id", "catalog_fingerprint")
                if key in row
            }
            yield {
                **metadata,
                "corpus_sentence_ordinal": ordinal,
                "document_ordinal": row["document_ordinal"],
                "document_sentence_ordinal": row["document_sentence_ordinal"],
                "definition": unit,
                "span": row["span"],
                "length": end - start,
                "counts": counts,
            }


def record_batches(
    rows: Iterable[Mapping[str, Any]], *, batch_size: int = 4096, features: Sequence[str] | None = None
) -> Iterator[Any]:
    """Stream stable Arrow columns plus the original JSON for lossless nested fields."""
    import pyarrow as pa

    if batch_size <= 0:
        raise ValueError("batch_size must be positive")
    names = ("corpus_sentence_ordinal", "document_ordinal", "document_sentence_ordinal")
    fields = [(name, pa.uint64()) for name in (*names, "start", "end", "length")]
    metadata = ("source_identity", "analysis_identity", "run_id", "catalog_fingerprint")
    fields.extend((key, pa.string()) for key in metadata)
    fields.extend([("definition", pa.string()), ("record_json", pa.large_string())])
    if features is None:
        fields.extend([("pattern", pa.string()), ("sequence", pa.uint64()), ("surface", pa.large_string())])
    else:
        if isinstance(features, str) or len(features) != len(set(features)):
            raise ValueError("expected distinct feature names")
        fields.extend(("count." + name, pa.uint64()) for name in features)
    schema = pa.schema(fields)
    source = iter(rows)
    while batch := list(islice(source, batch_size)):
        projected = []
        for row in batch:
            start, end = row["span"]["start"], row["span"]["end"]
            out = {
                key: row.get(key)
                for key in (*names, *metadata, "definition", "pattern", "sequence", "surface")
            }
            out.update(
                start=start, end=end, length=end - start, record_json=json.dumps(row, ensure_ascii=False)
            )
            if features is not None:
                out.update(("count." + name, row["counts"][name]) for name in features)
            projected.append(out)
        yield pa.RecordBatch.from_pylist(projected, schema=schema)
