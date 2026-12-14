"""Population checks shared by streaming consumers and the standalone examples."""

import json
from collections.abc import Callable, Iterable, Iterator, Mapping
from typing import Any


def require_complete(
    run: Mapping[str, Any],
    complete: Mapping[str, Any] | None,
    *,
    allow_sample: bool = False,
    emitted: int | None = None,
) -> None:
    """Require all results in the selected scope. Sampling needs explicit consent."""
    if complete is None:
        raise ValueError("missing complete event")
    if complete.get("coverage") != "full" or complete.get("termination") != "eof":
        raise ValueError(
            "the run stopped early, expected full coverage terminating at eof"
        )
    if complete.get("retained_matches") is not None:
        raise ValueError("the run kept a --retain sample; rerun without --retain")
    if not allow_sample and run.get("sample") is not None:
        raise ValueError("the run sampled the corpus; rerun without --sample")
    expected = complete.get("counters", {}).get("records_emitted")
    if emitted is not None and expected is not None and emitted != expected:
        raise ValueError(f"expected {expected} records, received {emitted}")


_Row = dict[str, Any]
_Count = tuple[str, tuple[str, ...], int]


def _events(source: Iterable[str | bytes]) -> Iterator[tuple[str, _Row]]:
    for number, line in enumerate(source, 1):
        if not line.strip():
            continue
        event = json.loads(line)
        if not isinstance(event, dict) or event.get("schema") != "lingrep.query/v2":
            raise ValueError(f"line {number}: expected lingrep.query/v2")
        if not isinstance(event.get("data"), dict):
            raise TypeError(f"line {number}: expected event data")
        yield event.get("type", ""), event["data"]


def read_counts(
    source: Iterable[str | bytes],
    *,
    keys: Mapping[str, tuple[str, ...]] | None = None,
    matches: Callable[[Iterator[_Row]], Iterable[_Count]] | None = None,
) -> Iterator[_Count]:
    """Yield (pattern, ordered scalar key, frequency) from a complete summary.

    Exhaust the iterator before publishing results. Coverage and totals are
    checked at EOF. The optional matches reducer handles match evidence
    instead and must consume every record. Keys apply only to summaries.
    """
    events = read_export(source)
    _, run = next(events)
    rows = (data for kind, data in events if kind in ("match", "summary"))
    if run["mode"] == "summarize":
        yield from _summary_counts(rows, keys)
    elif run["mode"] == "matches" and matches is not None:
        yield from matches(rows)
        if next(rows, None) is not None:
            raise ValueError("matches reducer left unread records")
    else:
        raise ValueError("expected ling summarize --json --top all")


def read_export(source: Iterable[str | bytes]) -> Iterator[tuple[str, _Row]]:
    """Yield (event type, data) from a matches or corpus summary JSONL stream.

    Only the final complete event establishes that the population is usable.
    Partial, sampled, retained and truncated exports raise ValueError.
    """
    stream = _events(source)
    kind, run = next(stream, (None, None))
    if kind != "run" or run is None or not isinstance(run.get("mode"), str):
        raise ValueError("stream must begin with a ling run event")
    if run["mode"] not in ("matches", "summarize"):
        raise ValueError("expected matches or summarize")
    yield kind, run
    summary = run["mode"] == "summarize"
    if summary and run.get("requested_top") is not None:
        raise ValueError("rerun summarize with --top all")
    emitted = total = 0
    for kind, data in stream:
        if kind == "definition":
            yield kind, data
            continue
        if kind == "complete":
            counters = data.get("counters", {})
            if not isinstance(counters, dict):
                raise TypeError("expected completion counters")
            require_complete(run, data, emitted=emitted)
            if summary and (
                type(counters.get("matches_found")) is not int
                or counters["matches_found"] != total
                or type(counters.get("records_emitted")) is not int
            ):
                raise ValueError(
                    "summary counts must cover every match, check keys and --top all"
                )
            if next(stream, None) is not None:
                raise ValueError("event follows the complete event")
            yield kind, data
            return
        if kind != ("summary" if summary else "match"):
            raise ValueError(f"unexpected event type {kind}")
        emitted += 1
        if summary:
            count = data.get("count")
            if type(count) is not int or count <= 0 or data.get("document") is not None:
                raise ValueError("expected positive corpus-wide counts")
            total += count
        yield kind, data
    raise ValueError("no complete event")


def _summary_counts(
    rows: Iterator[_Row], keys: Mapping[str, tuple[str, ...]] | None
) -> Iterator[_Count]:
    expected = {} if keys is None else dict(keys)
    for row in rows:
        pattern = row.get("pattern")
        group = row.get("group")
        if (
            not isinstance(pattern, str)
            or not isinstance(group, dict)
            or group.get("kind") != "key"
        ):
            raise ValueError("expected named patterns with declared keys")
        fields = group.get("fields")
        if (
            not isinstance(fields, list)
            or not fields
            or not all(
                isinstance(f, dict)
                and f.get("kind") == "scalar"
                and isinstance(f.get("name"), str)
                and isinstance(f.get("value"), str)
                for f in fields
            )
        ):
            raise ValueError("expected scalar key fields")
        names = tuple(f["name"] for f in fields)
        if keys is None:
            expected.setdefault(pattern, names)
        if expected.get(pattern) != names:
            raise ValueError(f"unexpected key for {pattern}: {names}")
        yield pattern, tuple(f["value"] for f in fields), row["count"]
