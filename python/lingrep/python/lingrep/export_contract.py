"""Population checks shared by streaming consumers and the standalone examples."""

from collections.abc import Mapping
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
        raise ValueError("the run stopped early, expected full coverage terminating at eof")
    if complete.get("retained_matches") is not None:
        raise ValueError("the run kept a --retain sample; rerun without --retain")
    if not allow_sample and run.get("sample") is not None:
        raise ValueError("the run sampled the corpus; rerun without --sample")
    expected = complete.get("counters", {}).get("records_emitted")
    if emitted is not None and expected is not None and emitted != expected:
        raise ValueError(f"expected {expected} records, received {emitted}")
