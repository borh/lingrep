import cProfile
import hashlib
import json
import resource
import sys
from itertools import cycle, islice
from time import perf_counter

import pyarrow
from lingrep import Tokenizer, token_batches

tokenizer = Tokenizer()
texts = ("猫が眠る。", "この本を読みました。", "", "🍣を食べたい。", "東京の電車が来た。")
sentences = islice(cycle(texts), 50000)
digest = hashlib.sha256()


def scan():
    rows = 0
    for batch in token_batches(tokenizer.analyze_pipe(sentences, attributes=["surface", "lemma"])):
        rows += batch.num_rows
        digest.update(memoryview(batch.serialize()))
    return rows


start = perf_counter()
cpu = resource.getrusage(resource.RUSAGE_SELF).ru_utime
if "--profile" in sys.argv:
    profile = cProfile.Profile()
    rows = profile.runcall(scan)
    profile.print_stats(sort="tottime")
else:
    rows = scan()
usage = resource.getrusage(resource.RUSAGE_SELF)
print(json.dumps(dict(seconds=perf_counter() - start, user=usage.ru_utime - cpu,
                      rss=usage.ru_maxrss, rows=rows, digest=digest.hexdigest(),
                      pyarrow=pyarrow.__version__)))
