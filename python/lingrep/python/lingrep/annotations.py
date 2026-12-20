"""Apply external annotations to the CoNLL-U export of an immutable corpus."""

import json
import subprocess
from collections.abc import Iterable, Iterator
from itertools import groupby
from os import PathLike
from tempfile import TemporaryFile
from typing import Any, TextIO

from .observations import Address, Annotation, Identity

_LAYERS = {
    "pas": "knp.base_phrase",
    "bridging": "knp.base_phrase",
    "coreference": "knp.base_phrase",
    "discourse": "knp.clause",
}
_SPANS = "# lingrep_spans = "
_LINKS = "# lingrep_relations = "


def _sentences(stream: TextIO) -> Iterator[list[str]]:
    stream.seek(0)
    for content, lines in groupby(stream, key=lambda line: bool(line.strip())):
        if content:
            yield list(lines)


def _comment(lines: list[str], prefix: str) -> str | None:
    return next((line[len(prefix) :].strip() for line in lines if line.startswith(prefix)), None)


def annotated_conllu(
    executable: str | PathLike[str], corpus: str | PathLike[str], annotations: Iterable[Annotation]
) -> Iterator[str]:
    """Yield CoNLL-U sentences with existing span IDs preserved and labels and links appended."""
    probe = subprocess.check_output([executable, "--json", "tokenize", "--limit", "1", "--corpus", corpus])
    identity = Identity.from_event(json.loads(probe.splitlines()[0])["data"])
    labels: dict[int, list[Annotation]] = {}
    links: dict[int, list[Annotation]] = {}
    endpoints: dict[int, dict[tuple[Address, str], int]] = {}
    for item in annotations:
        if item.span.identity != identity:
            raise ValueError("annotation identity mismatch")
        if item.target is None:
            labels.setdefault(item.span.sentence, []).append(item)
        else:
            if item.name not in _LAYERS or not isinstance(item.value, str):
                raise ValueError("a native relation requires a supported layer and string label")
            links.setdefault(item.span.sentence, []).append(item)
            for endpoint in (item.span, item.target):
                endpoints.setdefault(endpoint.sentence, {})[endpoint, _LAYERS[item.name]] = -1

    pending = set(labels) | set(endpoints)
    ids: dict[int, tuple[int, str]] = {}
    with TemporaryFile(mode="w+", encoding="utf-8") as data:
        subprocess.run(
            [executable, "tokenize", "--output-format", "conllu", "--corpus", corpus],
            stdout=data,
            check=True,
        )
        document = 0
        for index, lines in enumerate(_sentences(data)):
            if any(line.startswith("# newdoc") for line in lines):
                document += 1
            if index not in pending:
                continue
            pending.remove(index)
            length = sum(line.split("\t", 1)[0].isdigit() for line in lines)
            original = json.loads(_comment(lines, _SPANS) or "[]")
            if index in endpoints:
                sent_id = _comment(lines, "# sent_id = ")
                if not sent_id:
                    raise ValueError("relation endpoints require sent_id")
                ids[index] = document, sent_id
                for span, kind in endpoints[index]:
                    if span.end > length:
                        raise ValueError("relation endpoint outside sentence")
                    matches = [
                        i
                        for i, s in enumerate(original)
                        if (s["kind"], s["start"], s["end"]) == (kind, span.start, span.end)
                    ]
                    if len(matches) > 1:
                        raise ValueError("ambiguous relation endpoint")
                    endpoints[index][span, kind] = matches[0] if matches else len(original)
                    if not matches:
                        original.append({"kind": kind, "start": span.start, "end": span.end})
            if any(a.span.end > length for a in labels.get(index, [])):
                raise ValueError("annotation outside sentence")
        if pending:
            raise ValueError("annotation outside corpus")

        for index, lines in enumerate(_sentences(data)):
            if index not in labels and index not in endpoints:
                yield "".join(lines) + "\n"
                continue
            spans = json.loads(_comment(lines, _SPANS) or "[]")
            for (span, kind), number in endpoints.get(index, {}).items():
                if number == len(spans):
                    spans.append({"kind": kind, "start": span.start, "end": span.end})
            for item in labels.get(index, []):
                spans.append(
                    {
                        "kind": item.name,
                        "start": item.span.start,
                        "end": item.span.end,
                        "label": str(item.value),
                    }
                )
            comments = [_SPANS + json.dumps(spans, ensure_ascii=False) + "\n"]
            if index in links:
                table: dict[str, Any] = json.loads(_comment(lines, _LINKS) or '{"version":1,"edges":[]}')
                for item in links[index]:
                    target = item.target
                    assert target is not None
                    if ids[index][0] != ids[target.sentence][0]:
                        raise ValueError("relations cannot cross documents")
                    kind = _LAYERS[item.name]
                    table.setdefault("edges", []).append(
                        {
                            "layer": item.name,
                            "label": item.value,
                            "source_span": endpoints[index][item.span, kind],
                            "target": {
                                "kind": "span",
                                "sentence": ids[target.sentence][1],
                                "span": endpoints[target.sentence][target, kind],
                            },
                        }
                    )
                comments.append(_LINKS + json.dumps(table, ensure_ascii=False) + "\n")
            kept = [
                line
                for line in lines
                if not line.startswith(_SPANS) and not (index in links and line.startswith(_LINKS))
            ]
            first = next(i for i, line in enumerate(kept) if not line.startswith("#"))
            yield "".join(kept[:first] + comments + kept[first:]) + "\n"
