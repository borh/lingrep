import cProfile
import hashlib
import json
import resource
import sys
from itertools import cycle, islice
from pathlib import Path
from tempfile import TemporaryDirectory
from time import perf_counter

import polars as pl
from lingrep import Query, Tokenizer
from lingrep.polars_expr import matches, tokenize

tok = Tokenizer()
mode = sys.argv[1]
texts = ["猫が眠る。", "この本を読みました。", None, "", "🍣を食べたい。", "東京の電車が来た。"]
frame = pl.LazyFrame({"text": list(islice(cycle(texts), 20000))})
if mode == "plain":
    expr = matches(pl.col("text"), Query("noun := (?<noun> [upos=NOUN])."), tokenizer=tok)
elif mode == "tokens":
    expr = tokenize(pl.col("text"), tokenizer=tok, attributes=["surface", "lemma", "char_start", "char_end"])
else:
    with TemporaryDirectory() as directory:
        catalog = Path(directory) / "annotated.lx"
        catalog.write_text(
            'interpret $noun as example {species: "猫"}\n'
            'classify by example\n'
            'noun := (?<noun> [upos=NOUN]).\n', encoding="utf-8",
        )
        compiled = Query.from_file(catalog).compile(tok.schema)
    expr = matches(pl.col("text"), compiled, tokenizer=tok)

def run():
    return frame.select(expr).collect(engine="streaming")

cpu = resource.getrusage(resource.RUSAGE_SELF).ru_utime
start = perf_counter()
if "--profile" in sys.argv:
    profiler = cProfile.Profile()
    result = profiler.runcall(run)
    profiler.print_stats(sort="tottime")
else:
    result = run()
elapsed = perf_counter() - start
usage = resource.getrusage(resource.RUSAGE_SELF)
digest = hashlib.sha256(repr(result.schema).encode())
for chunk in result.iter_slices(1024):
    digest.update(json.dumps(chunk.to_dicts(), ensure_ascii=False, sort_keys=True).encode())
print(json.dumps(dict(wall=elapsed, user=usage.ru_utime - cpu,
                      rss=usage.ru_maxrss, rows=result.height, digest=digest.hexdigest())))
