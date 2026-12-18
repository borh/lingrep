"""Convert NPCMJ CorpusSearch `.psd` trees to words and `npcmj.phrase` spans.

A leaf beginning with an ASCII asterisk is an empty category, an `*ICH*-N`
trace, or an annotator-inserted word (NPCMJ annotation manual, 2020-05-01), so
it is not a source token. `COMMENT` nodes hold annotator notes and are skipped.
`IP` and `CP` labels name their clause type in the second segment; the other
segments after the category are function tags.

A phrase's head is a content word, following KNP's `<文節主辞>`: its rightmost
direct child word outside `FUNCTION_TAGS`, else the head of its rightmost child
phrase without a function tag other than `PRD`. The head is `食べ` in
`食べていた`, `学生` in `学生だ`, `実施` in `実施する`, and `なる` in `なるんだ`.
"""

import re
from collections import defaultdict

SPAN_KIND = "npcmj.phrase"
INDEX = re.compile(r"-(\d+)$")
ICH = re.compile(r"\*ICH\*-(\d+)")
ATOM = re.compile(r"[()]|[^\s()]+")
TAG = re.compile(r"[-;]")
FUNCTION_TAGS = frozenset(
    {"P", "AX", "AXD", "MD", "NEG", "PASS", "PASS2", "VB0", "VB2", "FN", "CONJ"}
    | {"PU", "PUL", "PUR", "PUQ", "SYM"}
)


def tokens(text):
    return ATOM.findall(text)


def parse_node(items, position):
    if items[position] != "(":
        raise ValueError(f"expected '(' at token {position}")
    position += 1
    label = None
    if position < len(items) and items[position] not in ("(", ")"):
        label = items[position]
        position += 1
    children = []
    while True:
        if position >= len(items):
            raise ValueError("unbalanced parentheses")
        item = items[position]
        if item == ")":
            return (label, children), position + 1
        if item == "(":
            child, position = parse_node(items, position)
        else:
            child, position = item, position + 1
        children.append(child)


def trees(text):
    items = tokens(text)
    position = 0
    while position < len(items):
        tree, position = parse_node(items, position)
        yield tree


def label_features(name):
    if name == "multi-sentence":
        return ["category=multi-sentence"]
    segments = name.split("-")
    width = 2 if segments[0] in ("IP", "CP") and len(segments) > 1 else 1
    category = "-".join(segments[:width])
    return [f"category={category}"] + [f"function={f}" for f in segments[width:]]


def phrase_functions(label):
    name = INDEX.sub("", label.partition(";")[0])
    return [f for f in label_features(name) if f.startswith("function=")]


def sentence(tree):
    """Return `(sent_id, words, spans, warnings)` for one wrapped tree."""
    label, children = tree
    ids = [c for c in children if isinstance(c, tuple) and c[0] == "ID"]
    roots = [c for c in children if not (isinstance(c, tuple) and c[0] == "ID")]
    if len(ids) != 1 or not roots or not all(isinstance(r, tuple) for r in roots):
        raise ValueError("tree is not '( ROOT (ID ...) )'")
    id_children = ids[0][1]
    if len(id_children) != 1 or isinstance(id_children[0], tuple):
        raise ValueError("ID node must hold one atom")
    sent_id = id_children[0]
    words, spans, warnings = [], [], []
    displaced, traces = defaultdict(list), defaultdict(list)

    def visit(node, parent):
        """Append the node's words and spans; return its head word index or `None`."""
        label, children = node
        if label is None or label == "COMMENT":
            return None
        if len(children) == 1 and isinstance(children[0], str):
            if children[0].startswith("*"):
                return None
            words.append({"text": children[0], "xpos": label})
            if TAG.split(label)[0] in FUNCTION_TAGS:
                return None
            return len(words) - 1
        atoms = [child for child in children if isinstance(child, str)]
        if atoms:
            warnings.append(f"dropped bare atoms {atoms} under {label}")
        start, index = len(words), len(spans)
        spans.append(None)
        covert, word_head, phrase_head = [], None, None
        for child in children:
            if not isinstance(child, tuple):
                continue
            child_label, grandchildren = child
            leaf = grandchildren[0] if len(grandchildren) == 1 else None
            if isinstance(leaf, str) and leaf.startswith("*"):
                name = child_label.partition(";")[0]
                if trace := ICH.fullmatch(leaf):
                    traces[trace[1]].append(name)
                    leaf = "*ICH*"
                covert.append(f"covert={name} {leaf}")
            head = visit(child, index)
            if head is None:
                continue
            if isinstance(leaf, str):
                word_head = head
            elif set(phrase_functions(child_label)) <= {"function=PRD"}:
                phrase_head = head
        if len(words) == start:
            spans[index] = False
            return None
        name, _, sort = label.partition(";")
        if overt := INDEX.search(name):
            displaced[overt[1]].append(index)
            name = name[: overt.start()]
        annotations = {"features": label_features(name) + covert}
        if sort:
            annotations["memo"] = sort
        span = {"kind": SPAN_KIND, "start": start, "end": len(words), "label": name}
        head = word_head if word_head is not None else phrase_head
        if head is not None:
            span["head"] = head
        span["annotations"] = annotations
        spans[index] = (span, parent)
        return head

    # The release has trees whose wrapper holds a stray sibling of the root,
    # or carries the root label itself; both keep every word.
    for root in [(label, roots)] if label is not None else roots:
        visit(root, None)
    for number in sorted(displaced.keys() | traces.keys()):
        if not (displaced[number] and traces[number]):
            warnings.append(f"index -{number} has no matching *ICH*-{number} pair")
            continue
        for index in displaced[number]:
            features = spans[index][0]["annotations"]["features"]
            features.extend(f"ich={name}" for name in traces[number])
    # Ancestors of a kept phrase contain its tokens, so they are kept too.
    kept = [i for i, entry in enumerate(spans) if entry]
    renumber = {old: new for new, old in enumerate(kept)}
    linked = []
    for old in kept:
        span, parent = spans[old]
        if parent is not None:
            span["governor"] = renumber[parent]
        linked.append(span)
    return sent_id, words, linked, warnings
