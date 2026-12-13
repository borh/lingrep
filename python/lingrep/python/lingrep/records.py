"""Result types for native sentence matches and published corpus searches."""
from typing import Any, TypedDict

Cell = str | list[str] | None


class Span(TypedDict):
    """A half-open range: token indices for `span`, code points for `char_span`."""
    start: int
    end: int


class Capture(TypedDict):
    name: str
    hygienic_path: str
    span: Span
    char_span: Span | None


class LexicalMatch(TypedDict):
    term: str
    matched_by: list[str]


class RawMatch(TypedDict):
    pattern: str
    span: Span
    char_span: Span | None
    captures: list[Capture]
    interpretations: list[dict[str, Any]]
    graph_bindings: list[dict[str, Any]]
    lexical: LexicalMatch | None


class Witness(TypedDict, total=False):
    source_span: Span
    context_before: int
    context_after: int
    name: str
    kind: str
    site: str
    span: Span
    value: str


class _OptionalHitFields(TypedDict, total=False):
    definition: str
    witnesses: list[Witness]
    evidence: dict[str, Any]
    interpretations: list[dict[str, Any]]
    graph_bindings: list[dict[str, Any]]
    sequence: int
    document_ordinal: int
    document_sentence_ordinal: int
    char_span: Span
    source_metadata: dict[str, Any]


class PublishedMatch(_OptionalHitFields):
    pattern: str
    surface: str
    span: Span
    captures: list[dict[str, Any]]
    tokens: list[dict[str, Any]]
    corpus_sentence_ordinal: int
