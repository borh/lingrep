from collections.abc import Iterable, Iterator, Sequence
from os import PathLike
from typing import TYPE_CHECKING, Literal

from ._native import PreparedTokenStream, Sentence

if TYPE_CHECKING:
    from pyarrow import RecordBatch


def token_batches(sentences: Iterable[Sentence], *, attributes: Sequence[str] = ("surface", "lemma")) -> Iterator["RecordBatch"]:
    """Yield Arrow batches with sentence-relative token indices and Unicode offsets."""
    import pyarrow as pa

    if isinstance(attributes, str):
        raise TypeError("attributes must be a sequence of attribute names")
    keys = tuple(attributes)
    positions = ("sentence_index", "token_index", "char_start", "char_end")
    names = positions + keys
    if len(names) != len(set(names)):
        raise ValueError("attribute names must be unique and distinct from position columns")
    columns: list[list[object]] = [[] for _ in names]
    schema = None
    kinds = None
    emitted = False
    for index, sentence in enumerate(sentences):
        current_kinds = tuple(sentence._is_set(key) for key in keys)
        if kinds is None:
            kinds = current_kinds
            types = [pa.uint64()] + [pa.uint32()] * 3 + [
                pa.list_(pa.string()) if is_set else pa.string() for is_set in kinds
            ]
            schema = pa.schema(zip(names, types))
        elif current_kinds != kinds:
            raise ValueError("sentence column kinds differ within the stream")
        starts, ends = sentence._char_offsets()
        columns[0].extend([index] * len(sentence))
        columns[1].extend(range(len(sentence)))
        columns[2].extend(starts)
        columns[3].extend(ends)
        for key, column in zip(keys, columns[len(positions):]):
            column.extend(sentence.column(key))
        if len(columns[0]) >= 8192:
            yield pa.RecordBatch.from_pydict(dict(zip(names, columns)), schema=schema)
            emitted = True
            columns = [[] for _ in names]
    if schema is not None and (columns[0] or not emitted):
        yield pa.RecordBatch.from_pydict(dict(zip(names, columns)), schema=schema)


def prepared_token_batches(
    path: str | PathLike[str],
    *,
    attributes: Sequence[str] = ("surface", "lemma"),
    sentence_flags: Sequence[str] = (),
    exclude_sentences: str | PathLike[str] | None = None,
    exclusion_mode: Literal["drop", "flag"] = "drop",
) -> Iterator["RecordBatch"]:
    """Stream selected token columns from a prepared corpus.

    Pass a sentence-exclusion file from the CLI to skip listed sentences or
    mark their rows with a boolean `sentence_excluded` column in flag mode.

    Token attributes can carry corpus text. The caller controls where batches are kept or sent.
    """
    import pyarrow as pa

    if isinstance(attributes, str) or isinstance(sentence_flags, str):
        raise TypeError("attributes and sentence_flags must be sequences of names")
    if exclusion_mode not in ("drop", "flag"):
        raise ValueError("exclusion_mode must be 'drop' or 'flag'")
    flag_exclusions = exclusion_mode == "flag"
    if flag_exclusions and exclude_sentences is None:
        raise ValueError("exclusion_mode='flag' requires exclude_sentences")
    keys = tuple(attributes)
    flags = tuple(sentence_flags)
    positions = ("document_ordinal", "corpus_sentence_ordinal", "document_sentence_ordinal",
                 "token_index", "char_start", "char_end")
    names = positions + keys + tuple(f"@sentence.{key}" for key in flags)
    if flag_exclusions:
        names += ("sentence_excluded",)
    if len(names) != len(set(names)):
        raise ValueError("column names must be unique")
    stream = PreparedTokenStream(
        path, keys, flags, exclude_sentences=exclude_sentences, flag_exclusions=flag_exclusions,
    )
    kinds = [pa.uint64()] * 4 + [pa.uint32()] * 2 + [
        pa.list_(pa.string()) if is_set else pa.string() for is_set in stream.attribute_is_set
    ] + [pa.bool_()] * len(flags)
    if flag_exclusions:
        kinds.append(pa.bool_())
    schema = pa.schema(zip(names, kinds))
    for columns in stream:
        if columns["token_index"]:
            yield pa.RecordBatch.from_pydict(columns, schema=schema)
