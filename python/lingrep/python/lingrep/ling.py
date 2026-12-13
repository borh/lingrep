import json
import subprocess
import warnings
from collections.abc import Iterable, Iterator, Sequence
from contextlib import contextmanager
from os import PathLike, fspath
from pathlib import Path
from tempfile import TemporaryFile
from typing import IO, Any, cast

from ._native import QueryStream
from .annotations import annotated_conllu
from .observations import Annotation, Identity, observations, record_batches
from .query import Query, as_query
from .records import PublishedMatch


def _diagnostics(stderr: str) -> tuple[list[dict[str, Any]], list[str]]:
    """Split `ling --json` stderr into diagnostic records and one summary line for each."""
    records, summaries = [], []
    for line in stderr.splitlines():
        try:
            data = json.loads(line)["data"]
            summary = f"{data['code']}: {data['message']}"
        except (ValueError, KeyError, TypeError):
            summaries.append(line)
            continue
        where = data.get("location")
        if isinstance(where, dict) and where.get("source_name"):
            summary += f" ({where['source_name']}:{where.get('line')}:{where.get('column')})"
        records.append(data)
        summaries.append(summary)
    return records, summaries


class SearchError(subprocess.CalledProcessError):
    """`ling` exited with a failure; `stderr` holds what it reported."""

    def __str__(self) -> str:
        stderr = self.stderr
        if isinstance(stderr, bytes):
            stderr = stderr.decode("utf-8", "replace")
        return "\n".join([super().__str__(), *_diagnostics(stderr or "")[1]])


def _source_arg(query: str | Query) -> str:
    source = as_query(query)._source
    return f"--patterns={source}" if isinstance(source, Path) else f"--pattern={source}"


class Ling:
    """Run queries through the `ling` executable, which applies catalog publication policy."""

    def __init__(self, executable: str | PathLike[str] = "ling") -> None:
        self.executable = executable

    def __repr__(self) -> str:
        return f"Ling({str(self.executable)!r})"

    def check(self, query: str | Query) -> "subprocess.CompletedProcess[bytes]":
        return subprocess.run([self.executable, "check", _source_arg(query)], check=True)

    def annotated_conllu(
        self, corpus: str | PathLike[str], annotations: Iterable[Annotation]
    ) -> Iterator[str]:
        return annotated_conllu(self.executable, corpus, annotations)

    @contextmanager
    def search(
        self,
        query: str | Query,
        *,
        text: str | None = None,
        path: str | PathLike[str] | None = None,
        corpus: str | PathLike[str] | None = None,
        source_metadata: Sequence[str] = (),
        raw_matches: bool = False,
        candidates: bool = False,
        witnesses: bool = False,
        derivations: bool = False,
        evidence: bool = False,
        opportunities: tuple[str, str] | None = None,
        analyzer_config: str | PathLike[str] | None = None,
    ) -> Iterator["SearchResults"]:
        """Stream published match mappings. Inspect completion after exhausting the iterator."""
        if sum(x is not None for x in (text, path, corpus)) != 1:
            raise ValueError("supply exactly one of text, path or corpus")
        args: list[str | PathLike[str]] = [self.executable, "--json", "matches", _source_arg(query)]
        if raw_matches or candidates or witnesses or derivations:
            args.append("--raw-matches")
        if candidates:
            args.append("--candidates")
        if witnesses or derivations:
            args.append("--witnesses")
        if derivations:
            args.append("--derivations")
        if evidence:
            args.append("--evidence")
        if opportunities is not None:
            hit, unit = opportunities
            args.append(f"--opportunities={hit}/{unit}")
        if isinstance(source_metadata, str):
            source_metadata = (source_metadata,)
        for selector in source_metadata:
            args.extend(["--source-metadata", selector])
        if analyzer_config is not None:
            args.append(f"--analyzer-config={fspath(analyzer_config)}")
        with TemporaryFile() as stdin, TemporaryFile() as stderr:
            if text is not None:
                stdin.write(text.encode("utf-8"))
                stdin.seek(0)
                args.extend(["--input-format", "plain", "-"])
            elif corpus is not None:
                args.append(f"--corpus={fspath(corpus)}")
            elif path is not None:
                args.extend(["--", path])
            with subprocess.Popen(args, stdin=stdin, stdout=subprocess.PIPE, stderr=stderr) as proc:
                try:
                    yield SearchResults(proc, stderr)
                finally:
                    if proc.poll() is None:
                        proc.kill()


class SearchResults:
    """Iterate once for matches; `completion` and `diagnostics` are set when the stream ends."""

    def __init__(self, proc: "subprocess.Popen[bytes]", stderr: IO[bytes]) -> None:
        self.run: dict[str, Any] | None = None
        self.definitions: list[dict[str, Any]] = []
        self.completion: dict[str, Any] | None = None
        self.diagnostics: list[dict[str, Any]] = []
        self._emitted = 0
        self._matches = self._read(proc, stderr)

    def __iter__(self) -> Iterator[PublishedMatch]:
        return self._matches

    @property
    def identity(self) -> Identity:
        return Identity.from_event(self.completion or self.run or {})

    def require_complete(self, *, allow_sample: bool = False) -> None:
        from .export_contract import require_complete

        require_complete(self.run or {}, self.completion, allow_sample=allow_sample, emitted=self._emitted)

    def observations(self, unit: str, features: Sequence[str]) -> Iterator[dict[str, Any]]:
        if self._emitted:
            raise ValueError("observations require a fresh result stream")

        def check_names() -> None:
            unknown = {unit, *features} - {d["name"] for d in self.definitions}
            if unknown:
                raise ValueError(f"unknown definition(s): {sorted(unknown)}")

        def matches() -> Iterator[dict[str, Any]]:
            for index, hit in enumerate(self):
                if index == 0:
                    check_names()
                yield self._identified(hit)
            self.require_complete()
            check_names()

        yield from observations(matches(), unit, features)

    def _identified(self, hit: PublishedMatch) -> dict[str, Any]:
        run = self.run or {}
        return {
            **hit,
            **{
                k: run[k]
                for k in ("source_identity", "analysis_identity", "run_id", "catalog_fingerprint")
                if k in run
            },
        }

    def record_batches(self, *, batch_size: int = 4096) -> Iterator[Any]:
        if self._emitted:
            raise ValueError("record batches require a fresh result stream")
        yield from record_batches((self._identified(hit) for hit in self), batch_size=batch_size)
        self.require_complete()

    def _read(self, proc: "subprocess.Popen[bytes]", stderr: IO[bytes]) -> Iterator[PublishedMatch]:
        completion = None
        validator = QueryStream()
        assert proc.stdout is not None
        for number, line in enumerate(proc.stdout, 1):
            event = validator.push(line, number)
            if event is None:
                continue
            kind, data = event["type"], event["data"]
            if kind == "run":
                self.run = data
            elif kind == "definition":
                self.definitions.append(data)
            elif kind == "match":
                self._emitted += 1
                yield cast(PublishedMatch, data)
            elif kind == "complete":
                completion = data
        status = proc.wait()
        stderr.seek(0)
        reported = stderr.read().decode("utf-8", "replace")
        if status:
            raise SearchError(status, proc.args, stderr=reported)
        self.diagnostics, summaries = _diagnostics(reported)
        for summary in summaries:
            warnings.warn(summary)
        validator.finish()
        self.completion = completion
