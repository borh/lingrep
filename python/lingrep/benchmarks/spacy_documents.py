import cProfile
import hashlib
import json
import pstats
import resource
import sys
from time import perf_counter
from spacy.tokens import Doc
from spacy.vocab import Vocab
from lingrep import from_spacy

n = int(sys.argv[1])
doc = Doc(Vocab(), words=["猫", "は", "眠る", "。"] * n, spaces=[False] * (4*n),
          sent_starts=[True, False, False, False] * n)


def run():
    out = hashlib.sha256()
    for sentence in from_spacy(doc):
        columns = {key: sentence.column(key) for key in sentence.attributes}
        out.update(repr((sentence.text, sentence.char_spans, columns)).encode())
    return out.hexdigest()


usage = resource.getrusage(resource.RUSAGE_SELF)
start = perf_counter()
if "--profile" in sys.argv:
    profiler = cProfile.Profile()
    digest = profiler.runcall(run)
    pstats.Stats(profiler).sort_stats("tottime").print_stats(12)
else:
    digest = run()
wall = perf_counter() - start
end = resource.getrusage(resource.RUSAGE_SELF)
print(json.dumps(dict(wall=wall, user=end.ru_utime-usage.ru_utime, rss=end.ru_maxrss, digest=digest, rows=n)))
