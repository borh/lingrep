import argparse
import csv
import json
import os
import re
import shutil
import signal
import subprocess
import sys
from contextlib import ExitStack, contextmanager, suppress
from itertools import count
from pathlib import Path

PROTOCOL = Path(__file__).resolve().parents[1] / "adapter-protocol" / "src"
sys.path.insert(0, str(PROTOCOL))
from lingrep_adapter_protocol import (
    LoadedPipeline,
    ProjectionAttribute,
    RunHandshake,
    serve_batches,
)

CABOCHA_FIELDS = {
    0: "unidic.pos1",
    1: "unidic.pos2",
    2: "unidic.pos3",
    3: "unidic.pos4",
    4: "unidic.ctype",
    5: "unidic.cform",
    7: "lemma",
    8: "unidic.orth",
    9: "unidic.pron",
    10: "unidic.orthbase",
    11: "unidic.pronbase",
}
KNP_FIELDS = {
    1: "juman.reading",
    2: "lemma",
    3: "xpos",
    4: "juman.posid",
    5: "juman.subpos",
    6: "juman.subposid",
    7: "juman.ctype",
    8: "juman.ctypeid",
    9: "juman.cform",
    10: "juman.cformid",
}
MISSING_TAG = "__LINGREP_MISSING__"
FRAME_LIMIT = 1 << 20
ROOT = -1
CABOCHA_HEADER = re.compile(r"\* (\d+) (-?\d+[A-Z]) (\d+)/(\d+) \S+")
KNP_HEADER = re.compile(r"([*+])(?: (?:(\d+) )?(-?\d+[DPAI]))?(?:\s+(<.*>))?")
KNP_TAIL = re.compile(r'(?P<semantics>"(?:\\.|[^"\\])*"|NIL)?\s*(?P<features><.*>)?')
KNP_FEATURE = re.compile(r"<((?:\\.|[^>\\])*)>")
KNP_MEMO = re.compile(r'memo text="(.*?)"/')
KNP_SEMANTIC_ENTRY = re.compile(r"(?:\\.|[^\s\\])+")
KNP_ALT = re.compile(r'(.*)-(\d+)-(\d+)-(\d+)-(\d+)-(NIL|".*"|)')


def annotated_word(surface, fields, keys):
    if not surface:
        raise ValueError("empty analyzer surface")
    return {"text": surface} | {
        key: fields[index]
        for index, key in keys.items()
        if index < len(fields) and fields[index] not in {"", "*"}
    }


def flush_span(spans, kind, start, end, heads, parent, annotations=None):
    if start == end or any(not start <= head < end for head in heads):
        raise ValueError(f"empty {kind} or head outside the span")
    span = {"kind": kind, "start": start, "end": end}
    if len(heads) == 1:
        span["head"] = heads[0]
    if annotations:
        span["annotations"] = annotations
    spans.append((span, parent))


def link_spans(*layers):
    spans = []
    for layer in layers:
        offset = len(spans)
        for index, (span, parent) in enumerate(layer):
            if parent is not None and parent != ROOT:
                if not 0 <= parent < len(layer) or parent == index:
                    raise ValueError(f"invalid {span['kind']} governor {parent}")
                span["governor"] = offset + parent
            spans.append(span)
    return spans


def cabocha_sentence(lines):
    words, chunks = [], []
    current = None
    for line in lines:
        header = CABOCHA_HEADER.fullmatch(line)
        if header:
            if current is not None:
                start, head, parent = current
                flush_span(chunks, "bunsetsu", start, len(words), [head], parent)
            index, target, head, _ = header.groups()
            if int(index) != len(chunks):
                raise ValueError("CaboCha chunk IDs must be contiguous")
            current = len(words), len(words) + int(head), int(target[:-1])
            continue
        surface, separator, row = line.partition("\t")
        if not separator or current is None:
            raise ValueError(f"invalid CaboCha lattice row {line!r}")
        fields = next(csv.reader([row], strict=True))
        word = annotated_word(surface, fields, CABOCHA_FIELDS)
        if "unidic.pos1" in word:
            word["xpos"] = word["unidic.pos1"]
        words.append(word)
    if current is not None:
        start, head, parent = current
        flush_span(chunks, "bunsetsu", start, len(words), [head], parent)
    return words, link_spans(chunks)


def align(text, surfaces):
    positions = []
    char = byte = 0
    for surface in surfaces:
        if not surface:
            raise ValueError("empty analyzer surface")
        while (
            not text.startswith(surface, char)
            and char < len(text)
            and text[char].isspace()
        ):
            byte += len(text[char].encode())
            char += 1
        if not text.startswith(surface, char):
            raise ValueError(
                f"analyzer surface {surface!r} differs from input at byte {byte}"
            )
        end = byte + len(surface.encode())
        positions.append([byte, end])
        byte, char = end, char + len(surface)
    if text[char:] and not text[char:].isspace():
        raise ValueError(f"analyzer omitted source text starting at byte {byte}")
    return positions


def kytea_sentence(line, tags):
    words, fields, field = [], [], []
    escaped = False
    for char in line:
        if escaped:
            field.append(char)
            escaped = False
        elif char == "\\":
            escaped = True
        elif char == "/" and tags:
            fields.append("".join(field))
            field.clear()
        elif char == " ":
            if field or fields:
                words.append(kytea_word([*fields, "".join(field)], tags))
                fields.clear()
                field.clear()
        else:
            field.append(char)
    if escaped:
        raise ValueError("trailing escape in KyTea output")
    if fields or field:
        words.append(kytea_word([*fields, "".join(field)], tags))
    return words, []


def kytea_word(fields, tags):
    if tags and (
        len(fields) != 3 or not all(fields) or any("&" in f for f in fields[1:])
    ):
        raise ValueError("KyTea output must have exactly two single-valued tag slots")
    word = annotated_word(fields[0], [], {})
    if tags:
        word.update(
            {
                key: value
                for key, value in zip(("xpos", "kytea.pron"), fields[1:], strict=True)
                if value != MISSING_TAG
            }
        )
    return word


def knp_surface(surface):
    return {"\\␣": " ", "\\ ": " "}.get(surface, surface)


def knp_span_annotations(target, tags):
    annotations = {"dependency_type": target[-1]} if target else {}
    features = []
    for tag in KNP_FEATURE.findall(tags or ""):
        if memo := KNP_MEMO.fullmatch(tag):
            annotations["memo"] = memo[1]
        elif not tag.startswith("rel "):
            features.append(tag)
    if features:
        annotations["features"] = features
    return annotations


def knp_alternate(feature, surface):
    prefix = f"ALT-{surface}-"
    if not feature.startswith(prefix):
        return None
    raw = feature.removeprefix(prefix)
    fields = KNP_ALT.fullmatch(raw)
    if fields is None:
        return None
    reading_lemma, pos, subpos, ctype, cform, semantics = fields.groups()
    pair = reading_lemma.split("-")
    if len(pair) != 2 or not all(pair):
        return None
    return json.dumps(
        {
            "juman.reading": pair[0],
            "lemma": pair[1],
            "juman.posid": pos,
            "juman.subposid": subpos,
            "juman.ctypeid": ctype,
            "juman.cformid": cform,
            **({"juman.semantics": semantics} if semantics else {}),
        },
        ensure_ascii=False,
        separators=(",", ":"),
    )


def knp_sentence(lines, *, import_misc=False):
    words, phrases, bases = [], [], []
    phrase = base = None
    phrase_heads, base_heads = [], []
    sent_id = None

    def finish_base():
        if base is not None:
            start, parent, annotations = base
            flush_span(
                bases, "knp.base_phrase", start, len(words), base_heads, parent, annotations
            )

    def finish_phrase():
        if phrase is not None:
            start, parent, annotations = phrase
            flush_span(
                phrases, "bunsetsu", start, len(words), phrase_heads, parent, annotations
            )

    for line in lines:
        if line.startswith("#"):
            if line.startswith("# S-ID:"):
                identifiers = line.removeprefix("# S-ID:").split()
                if not identifiers:
                    raise ValueError("empty KNP sentence ID")
                sent_id = identifiers[0]
            continue
        if not line or line.startswith("@ "):
            continue
        header = KNP_HEADER.fullmatch(line)
        if header:
            kind, index, target, features = header.groups()
            parent = int(target[:-1]) if target else None
            annotations = knp_span_annotations(target, features)
            finish_base()
            base, base_heads = None, []
            if kind == "*":
                finish_phrase()
                phrase, phrase_heads = (len(words), parent, annotations), []
                expected = len(phrases)
            else:
                if phrase is None:
                    raise ValueError("KNP base phrase outside a bunsetsu")
                base = len(words), parent, annotations
                expected = len(bases)
            if index is not None and int(index) != expected:
                raise ValueError("KNP phrase IDs must be contiguous within each layer")
            continue
        if base is None or phrase is None:
            raise ValueError(f"KNP morpheme outside a base phrase: {line!r}")
        fields = re.split(r"[ 	]+", line, maxsplit=11)
        if len(fields) < 11 or not all(fields[i].isdigit() for i in (4, 6, 8, 10)):
            raise ValueError(f"invalid KNP morpheme row {line!r}")
        tail = KNP_TAIL.fullmatch(fields[11]) if len(fields) > 11 else None
        features = (tail.group("features") or "") if tail else ""
        if "<文節主辞>" in features:
            phrase_heads.append(len(words))
        if "<基本句-主辞>" in features or "<基本句主辞>" in features:
            base_heads.append(len(words))
        word = annotated_word(knp_surface(fields[0]), fields, KNP_FIELDS)
        if import_misc:
            misc = []
            if tail and (semantics := tail.group("semantics")):
                misc.append(("juman.semantics", semantics))
                if semantics != "NIL":
                    misc.extend(
                        ("juman.semantic", entry)
                        for entry in KNP_SEMANTIC_ENTRY.findall(semantics[1:-1])
                    )
            for feature in KNP_FEATURE.findall(features):
                misc.append(("knp.feature", feature))
                if feature.startswith("ALT-") and (
                    reading := knp_alternate(feature, fields[0])
                ):
                    misc.append(("knp.alternate", reading))
            if misc:
                word["misc"] = misc
        words.append(word)
    finish_base()
    finish_phrase()
    return words, link_spans(phrases, bases), sent_id


def read_line(stream, limit):
    data = stream.readline(limit + 1)
    if not data:
        return None, 0
    if len(data) > limit or not data.endswith(b"\n"):
        raise ValueError("analyzer returned an oversized or unterminated line")
    return data.decode("utf-8").removesuffix("\n").removesuffix("\r"), len(data)


def read_eos(stream, limit):
    lines = []
    while limit > 0:
        line, size = read_line(stream, limit)
        if line is None:
            if not lines:
                return None
            break
        if line == "EOS":
            return lines
        lines.append(line)
        limit -= size
    raise ValueError("missing EOS or analyzer sentence exceeds its byte limit")


def knp_records(stream):
    while (lines := read_eos(stream, FRAME_LIMIT)) is not None:
        yield lines


@contextmanager
def analyzer(command):
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    try:
        yield process
    finally:
        with suppress(BrokenPipeError):
            process.stdin.close()
        try:
            process.wait(timeout=0.2)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
        process.stdout.close()


@contextmanager
def sentence_timeout():
    def expired(_signal, _frame):
        raise TimeoutError("analyzer sentence exceeded 60 seconds")

    previous = signal.signal(signal.SIGALRM, expired)
    signal.setitimer(signal.ITIMER_REAL, 60)
    try:
        yield
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)


def send(process, lines):
    process.stdin.write(("\n".join(lines) + "\n").encode())
    process.stdin.flush()


def eos_response(process, limit):
    lines = read_eos(process.stdout, limit)
    if lines is None:
        raise ValueError(f"{process.args[0]} closed its output before EOS")
    return lines


def schema(provider, tags):
    match provider:
        case "cabocha":
            attributes = {*CABOCHA_FIELDS.values(), "xpos"}
        case "knp":
            attributes = set(KNP_FIELDS.values())
        case "kytea":
            attributes = {"xpos", "kytea.pron"} if tags else set()
    portable = ("text", "lemma", "xpos")
    attributes.add("text")
    keys = [key for key in portable if key in attributes]
    keys.extend(sorted(attributes.difference(portable)))
    return tuple(ProjectionAttribute(key, "scalar") for key in keys)


def run(args):
    attributes = schema(args.provider, args.pos_reading)

    def validate(projection):
        if any(attribute not in attributes for attribute in projection):
            raise ValueError(
                "requested attributes are unavailable from this analyzer configuration"
            )

    stdin, stdout = sys.stdin.buffer, sys.stdout.buffer
    handshake = RunHandshake.read(
        stdin,
        family="external",
        provider=args.provider,
        lock_digest="0" * 64,
        validate_projection=validate,
    )
    limit = min(FRAME_LIMIT, handshake.limits["max_record_bytes"])
    with ExitStack() as stack:
        if args.provider == "cabocha":
            command = [
                args.binary,
                "-f1",
                "-I0",
                "-O4",
                "-n0",
                "-P",
                "UNIDIC",
                "-t",
                "UTF-8",
                "-r",
                os.devnull,
                "-b",
                os.devnull,
                "-d",
                args.dictionary,
                "-m",
                args.parser_model,
                "-M",
                args.chunker_model,
            ]
        elif args.provider == "kytea":
            command = [
                args.binary,
                "-model",
                args.model,
                "-in",
                "raw",
                "-out",
                "full",
                "-unktag",
                "",
            ]
            command += (
                ["-tagmax", "1", "-deftag", MISSING_TAG]
                if args.pos_reading
                else ["-notags"]
            )
        else:
            command = [args.binary, "-tab", "-r", args.knprc]
            juman = stack.enter_context(analyzer([args.jumanpp, "--model", args.model]))
        process = stack.enter_context(analyzer(command))

        def analyze(text, input_id):
            if any(char in text for char in ("\n", "\r", "\0")):
                raise ValueError(
                    "line-oriented analyzers cannot accept embedded CR, LF or NUL"
                )
            if args.provider == "knp":
                send(juman, [text])
                morphemes = eos_response(juman, limit)
                if not morphemes:
                    return [], []
                send(process, [f"# S-ID:lingrep-{input_id}-1", *morphemes, "EOS"])
                words, spans, _ = knp_sentence(eos_response(process, limit))
                return words, spans
            send(process, [text])
            if args.provider == "cabocha":
                return cabocha_sentence(eos_response(process, limit))
            line, _ = read_line(process.stdout, limit)
            if line is None:
                raise ValueError("KyTea closed its output before returning a sentence")
            return kytea_sentence(line, args.pos_reading)

        probe = "猫が寝る。"
        with sentence_timeout():
            words, _ = analyze(probe, "probe")
        align(probe, (word["text"] for word in words))
        handshake.write_ready(
            stdout,
            LoadedPipeline(
                None, args.provider, "ja", "input-v1", attributes, (), "0" * 64
            ),
            backend="cpu",
            batch_size=1,
            profile_name=args.provider,
        )

        def write_batch(documents, response):
            for document in documents:
                text = document["text"]
                with sentence_timeout():
                    words, spans = analyze(text, document["input_id"])
                sentence = {
                    "source_range": [0, len(text.encode())],
                    "surface_ranges": align(text, (word["text"] for word in words)),
                    "alignment": {"kind": "identity"},
                    "word_count": len(words),
                    "values": [
                        word.get(attribute.key)
                        for word in words
                        for attribute in handshake.projection
                    ],
                }
                if spans:
                    sentence["spans"] = spans
                response.write_document(document["input_id"], [sentence])

        serve_batches(
            stdin, stdout, handshake.limits, handshake.segmentation, write_batch
        )


def executable(name):
    path = shutil.which(name)
    if path is None:
        raise ValueError(f"executable not found: {name}")
    return str(Path(path).resolve(strict=True))


def setup(args):
    argv = ["run", args.provider, "--binary", executable(args.binary or args.provider)]
    files = {argv[-1]}
    keys = {
        "cabocha": ("dictionary", "parser_model", "chunker_model"),
        "knp": ("model", "knprc"),
        "kytea": ("model",),
    }
    for key in keys[args.provider]:
        value = str(Path(getattr(args, key)).resolve(strict=True))
        argv.extend(["--" + key.replace("_", "-"), value])
        files.add(value)
    if args.provider == "knp":
        jumanpp = executable(args.jumanpp)
        argv.extend(["--jumanpp", jumanpp])
        files.add(jumanpp)
        files.update(str(Path(path).resolve(strict=True)) for path in args.resource)
    if args.pos_reading:
        argv.append("--pos-reading")

    def quote(value):
        return json.dumps(value, ensure_ascii=False)

    schema_items = [
        f'{{ key = {quote(attribute.key)}, kind = "scalar" }}'
        for attribute in schema(args.provider, args.pos_reading)
    ]
    code = sorted(
        str(path) for path in (PROTOCOL / "lingrep_adapter_protocol").glob("*.py")
    )
    config = "\n".join(
        [
            "version = 1",
            'kind = "protocol"',
            'language = "ja"',
            f"python = {quote(sys.executable)}",
            f"entrypoint = {quote(str(Path(__file__).resolve()))}",
            f"arguments = {quote(argv)}",
            f"implementation = {quote(code)}",
            f"resources = {quote(sorted(files))}",
            f"schema = [{', '.join(schema_items)}]",
            "",
        ]
    )
    with open(args.output, "x", encoding="utf-8") as output:
        output.write(config)
    print(str(Path(args.output).resolve()))


def conllu_token(value):
    if any(char in value for char in ("\t", "\r", "\n", "\0")):
        raise ValueError("KNP value cannot be represented as a CoNLL-U field")
    return value


def conllu_sentence(words, spans, sent_id, relations=None, entities=None):
    if not words:
        return b""
    header = json.dumps(spans, ensure_ascii=False, separators=(",", ":"))
    output = ["# sent_id = " + conllu_token(sent_id)] if sent_id else []
    output.append("# lingrep_spans = " + header)
    if relations is not None:
        record = {"version": 1, "edges": relations}
        if entities:
            record["entities"] = entities
        payload = json.dumps(
            record,
            ensure_ascii=False,
            separators=(",", ":"),
        )
        if len(payload.encode("utf-8")) > FRAME_LIMIT:
            raise ValueError(
                "sentence semantic relations exceed the CoNLL-U comment limit"
            )
        output.append("# lingrep_relations = " + payload)
    for index, word in enumerate(words, 1):
        entries = [
            (key, value) for key, value in word.items() if key.startswith("juman.")
        ]
        entries.extend(word.get("misc", []))
        misc = ["SpaceAfter=No"]
        misc.extend(
            f"{key}={value.replace('%', '%25').replace('|', '%7C').replace('=', '%3D')}"
            for key, value in entries
        )
        columns = [
            str(index),
            word["text"],
            word.get("lemma", "_"),
            "_",
            word.get("xpos", "_"),
            "_",
            "_",
            "_",
            "_",
            "|".join(misc),
        ]
        output.append("\t".join(conllu_token(field) for field in columns))
    return ("\n".join(output) + "\n\n").encode("utf-8")


def annotation_spans(sentence, words, sent_id, spans):
    if [word["text"] for word in words] != [
        knp_surface(morph.text) for morph in sentence.morphemes
    ]:
        raise ValueError(f"KNP morpheme alignment differs in sentence {sent_id!r}")

    entities = [
        {
            "kind": "ner",
            "start": entity.morphemes[0].index,
            "end": entity.morphemes[-1].index + 1,
            "label": entity.category.value,
        }
        for entity in sentence.named_entities
    ]
    clauses = getattr(sentence, "clauses", [])
    offset = len(spans) + len(entities)
    bases = {
        span["start"]: index
        for index, span in enumerate(spans)
        if span["kind"] == "knp.base_phrase"
    }
    owners = {
        bases[phrase.morphemes[0].index]: offset + index
        for index, clause in enumerate(clauses)
        for phrase in clause.base_phrases
    }

    yield from entities
    for index, clause in enumerate(clauses):
        span = {
            "kind": "knp.clause",
            "start": clause.morphemes[0].index,
            "end": clause.morphemes[-1].index + 1,
        }
        declared = [p for p in clause.base_phrases if "節-主辞" in p.features]
        head_phrase = (declared or clause.base_phrases)[-1]
        head = spans[bases[head_phrase.morphemes[0].index]]
        end = spans[bases[clause.end.morphemes[0].index]]
        features = [
            tag
            for tag in end.get("annotations", {}).get("features", [])
            if tag.startswith("節-")
        ]
        annotations = {}
        if features:
            annotations["features"] = features
        if "head" in head:
            span["head"] = head["head"]
            annotations["head_source"] = "declared" if len(declared) == 1 else "derived"
        parent = head.get("governor")
        for _ in clause.base_phrases:
            if parent is None or owners.get(parent) != offset + index:
                break
            parent = spans[parent].get("governor")
        if (
            parent is not None
            and (owner := owners.get(parent)) is not None
            and owner != offset + index
        ):
            span["governor"] = owner
        if annotations:
            span["annotations"] = annotations
        yield span


def rhoknp_frame(lines):
    return (
        re.sub(r"(?m)^([*+]) \d+ (?=-?\d+[A-Z])", r"\1 ", "\n".join(lines)) + "\nEOS\n"
    )


def imported_knp_records(source):
    for lines in knp_records(source):
        yield (lines, *knp_sentence(lines, import_misc=True))


def aligned_knp_records(records, original_text):
    from source_alignment import MAX_CODEPOINTS, original_word_spans

    byte_limit = 4 * MAX_CODEPOINTS
    with open(original_text, "rb") as original:
        data = original.read(byte_limit + 1)
    if len(data) > byte_limit:
        raise ValueError(f"original text alignment exceeds {byte_limit} UTF-8 bytes")
    text = data.decode("utf-8")
    if len(text) > MAX_CODEPOINTS:
        raise ValueError(f"original text alignment exceeds {MAX_CODEPOINTS} code points")
    document = []
    size = 0
    for record in records:
        size += sum(len(line.encode("utf-8")) + 1 for line in record[0])
        if size > (64 << 20):
            raise ValueError("original text alignment supports one KNP document up to 64 MiB")
        document.append(record)
    words = [word for _, sentence, _, _ in document for word in sentence]
    spans = original_word_spans(text, [word["text"] for word in words])
    for word, span in zip(words, spans, strict=True):
        if span is not None:
            start, end = span
            word.setdefault("misc", []).append(("LingrepOriginalSpan", f"{start}:{end}"))
    yield from document


def knp_documents(source, sentence_type):
    """Group consecutive KNP records by the document ID rhoknp derives from S-ID.

    A record without a document ID stays in the current document.
    """
    doc_id, records = None, []
    for record in source:
        probe = sentence_type()
        if record[3] is not None:
            probe.comment = f"# S-ID:{record[3]}"
        if records and probe.doc_id and probe.doc_id != doc_id:
            yield doc_id, records
            records = []
        if probe.doc_id:
            doc_id = probe.doc_id
        records.append(record)
    if records:
        yield doc_id, records


def import_document_relations(source, document_type, sentence_type):
    used_ids = set()
    generated_ids = (f"lingrep-anonymous-{ordinal}" for ordinal in count(1))
    for doc_id, document in knp_documents(source, sentence_type):
        write_document_relations(
            doc_id, document, document_type, used_ids, generated_ids
        )


def write_document_relations(doc_id, source, document_type, used_ids, generated_ids):
    from relation_import import document_relations

    records, frames = [], []
    size = 0
    for lines, words, spans, sent_id in source:
        if not words:
            raise ValueError("semantic relations require words in each KNP sentence")
        frame = rhoknp_frame(lines)
        size += len(frame.encode("utf-8"))
        if size > (64 << 20):
            raise ValueError(
                "semantic relation import supports KNP documents up to 64 MiB"
            )
        records.append((words, spans, sent_id))
        frames.append(frame)
    document = document_type.from_knp("".join(frames))
    used_ids.update(sent_id for _, _, sent_id in records if sent_id is not None)
    annotations = []
    for (words, spans, source_id), sentence in zip(
        records, document.sentences, strict=True
    ):
        if (source_id or "") != sentence.sid:
            raise ValueError("KNP sentence IDs differ after semantic parsing")
        sent_id = source_id
        if sent_id is None:
            sent_id = next(
                generated for generated in generated_ids if generated not in used_ids
            )
            used_ids.add(sent_id)
        spans.extend(annotation_spans(sentence, words, sent_id, spans))
        annotations.append((sent_id, spans))
    edges, memberships = document_relations(document, annotations)
    newdoc = f"# newdoc id = {conllu_token(doc_id)}\n".encode() if doc_id else b""
    for (words, spans, _), (sent_id, _) in zip(records, annotations, strict=True):
        sys.stdout.buffer.write(
            newdoc
            + conllu_sentence(words, spans, sent_id, edges[sent_id], memberships[sent_id])
        )
        newdoc = b""


def import_knp(args):
    if args.semantic_spans or args.semantic_relations:
        try:
            from rhoknp import Document, Sentence
        except ModuleNotFoundError as error:
            if error.name != "rhoknp":
                raise
            raise ValueError("semantic annotation import requires rhoknp") from error

    with ExitStack() as stack:
        source = (
            sys.stdin.buffer
            if args.input == "-"
            else stack.enter_context(open(args.input, "rb"))
        )
        records = imported_knp_records(source)
        if args.original_text is not None:
            records = aligned_knp_records(records, args.original_text)
        if args.semantic_relations:
            import_document_relations(records, Document, Sentence)
            return
        for lines, words, spans, sent_id in records:
            if args.semantic_spans and words:
                sentence = Sentence.from_knp(rhoknp_frame(lines))
                spans.extend(annotation_spans(sentence, words, sent_id, spans))
            sys.stdout.buffer.write(conllu_sentence(words, spans, sent_id))


def import_npcmj(args):
    from npcmj_import import sentence, trees

    for path in args.input:
        with open(path, encoding="utf-8") as source:
            text = source.read()
        newdoc = f"# newdoc id = {conllu_token(Path(path).stem)}\n".encode()
        done = 0
        try:
            for tree in trees(text):
                sent_id, words, spans, warnings = sentence(tree)
                for warning in warnings:
                    print(f"warning: {path}: {sent_id}: {warning}", file=sys.stderr)
                if words:
                    sys.stdout.buffer.write(
                        newdoc + conllu_sentence(words, spans, sent_id)
                    )
                    newdoc = b""
                done += 1
        except ValueError as error:
            raise ValueError(f"{path}: tree {done + 1}: {error}") from None


def main():
    parser = argparse.ArgumentParser()
    modes = parser.add_subparsers(dest="mode", required=True)
    for mode in ("setup", "run"):
        subparser = modes.add_parser(mode)
        providers = subparser.add_subparsers(dest="provider", required=True)
        for name in ("cabocha", "knp", "kytea"):
            options = providers.add_parser(name)
            if mode == "setup":
                options.add_argument(
                    "--output", required=True, help="new analyzer.toml path"
                )
            options.add_argument("--binary", required=mode == "run")
            options.set_defaults(pos_reading=False)
            if name == "cabocha":
                options.add_argument(
                    "--dictionary", required=True, help="UTF-8 MeCab UniDic directory"
                )
                options.add_argument("--parser-model", required=True)
                options.add_argument("--chunker-model", required=True)
            else:
                options.add_argument("--model", required=True)
                if name == "kytea":
                    options.add_argument("--pos-reading", action="store_true")
                else:
                    options.add_argument("--knprc", required=True)
                    options.add_argument("--jumanpp", default="jumanpp")
                    if mode == "setup":
                        options.add_argument(
                            "--resource",
                            action="append",
                            required=True,
                            help="KNP dictionary/model file or directory, repeatable",
                        )
    converter = modes.add_parser("import-knp")
    converter.add_argument("input", help="UTF-8 KNP tabular file, or - for stdin")
    converter.add_argument(
        "--original-text", type=Path, help="UTF-8 original text of the analyzed document"
    )
    converter.add_argument(
        "--semantic-spans",
        action="store_true",
        help="include named entities and clauses using rhoknp",
    )
    converter.add_argument(
        "--semantic-relations",
        action="store_true",
        help="include semantic spans and document relations in the CoNLL-U stream using rhoknp",
    )
    npcmj = modes.add_parser("import-npcmj")
    npcmj.add_argument(
        "input", nargs="+", help="UTF-8 NPCMJ .psd file; each becomes a document"
    )
    args = parser.parse_args()
    try:
        {
            "setup": setup,
            "run": run,
            "import-knp": import_knp,
            "import-npcmj": import_npcmj,
        }[args.mode](args)
    except (OSError, ValueError, csv.Error) as error:
        print(f"Japanese analyzer: {error}", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
