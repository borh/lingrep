import unicodedata

MAX_CODEPOINTS = 65_536
MAX_EDITS = 64
AMBIGUOUS = object()


def normalized(text):
    return "".join(
        char for char in unicodedata.normalize("NFKC", text) if not char.isspace()
    )


def normalized_source(text):
    start = 0
    chars, spans = [], []
    for end in range(1, len(text) + 1):
        if end < len(text) and unicodedata.category(text[end]).startswith("M"):
            continue
        if end < len(text) and text[end] in "\uff9e\uff9f":
            continue
        chunk = normalized(text[start:end])
        chars.append(chunk)
        spans.extend([(start, end)] * len(chunk))
        start = end
    return "".join(chars), spans


def banded_alignment(source, analyzed, band):
    """Find positions shared by all optimal paths within the edit budget."""
    width = 2 * band + 1
    unreachable = band + 1
    directions = bytearray((len(source) + 1) * width)
    previous = [unreachable] * (width + 2)
    diagonal, deletion, insertion = 1, 2, 4
    for i in range(len(source) + 1):
        current = [unreachable] * (width + 2)
        for j in range(max(0, i - band), min(len(analyzed), i + band) + 1):
            column = j - i + band + 1
            if i == j == 0:
                current[column] = 0
                continue
            replace = (
                previous[column] + (source[i - 1] != analyzed[j - 1])
                if i and j
                else unreachable
            )
            delete = previous[column + 1] + 1 if i else unreachable
            insert = current[column - 1] + 1 if j else unreachable
            cost = min(replace, delete, insert)
            if cost <= band:
                current[column] = cost
                directions[i * width + column - 1] = (
                    (diagonal if replace == cost else 0)
                    | (deletion if delete == cost else 0)
                    | (insertion if insert == cost else 0)
                )
        previous = current
    end = len(analyzed) - len(source) + band
    if previous[end + 1] > band:
        return None
    unseen = object()
    positions = [unseen] * len(analyzed)
    reachable = 8
    directions[len(source) * width + end] |= reachable

    def observe(index, position):
        if positions[index] is unseen:
            positions[index] = position
        elif positions[index] != position:
            positions[index] = AMBIGUOUS

    # Visit predecessors of the final cell in reverse topological order.
    for i in range(len(source), -1, -1):
        for j in range(min(len(analyzed), i + band), max(0, i - band) - 1, -1):
            cell = i * width + j - i + band
            direction = directions[cell]
            if not direction & reachable:
                continue
            if direction & diagonal:
                observe(j - 1, i - 1)
                directions[cell - width] |= reachable
            if direction & deletion:
                directions[cell - width + 1] |= reachable
            if direction & insertion:
                observe(j - 1, None)
                directions[cell - 1] |= reachable
    return positions


def original_word_spans(text, surfaces):
    if len(text) > MAX_CODEPOINTS:
        raise ValueError(
            f"original text alignment exceeds {MAX_CODEPOINTS} code points"
        )
    source, source_spans = normalized_source(text)
    words = [normalized(surface) for surface in surfaces]
    analyzed = "".join(words)
    if max(len(source), len(analyzed)) > MAX_CODEPOINTS:
        raise ValueError(
            f"original text alignment exceeds {MAX_CODEPOINTS} code points"
        )
    if source == analyzed:
        positions = range(len(analyzed))
    else:
        positions = None
        difference = abs(len(source) - len(analyzed))
        for band in (8, 16, 32, MAX_EDITS):
            if difference <= band:
                positions = banded_alignment(source, analyzed, band)
                if positions is not None:
                    break
        if positions is None:
            raise ValueError(f"original text alignment exceeds {MAX_EDITS} edits")

    spans = []
    offset = 0
    for word in words:
        end = offset + len(word)
        indexes = positions[offset:end]
        covered = (
            []
            if AMBIGUOUS in indexes
            else [source_spans[index] for index in indexes if index is not None]
        )
        spans.append((covered[0][0], covered[-1][1]) if covered else None)
        offset = end
    return spans
