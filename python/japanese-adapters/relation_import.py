from collections import defaultdict

from rhoknp.cohesion.argument import EndophoraArgument
from rhoknp.cohesion.exophora import ExophoraReferent
from rhoknp.cohesion.pas import normalize_case

BRIDGING_CASES = {"ノ", "ノ？"}


def document_relations(document, annotations):
    edges = defaultdict(list)
    memberships = defaultdict(list)
    named_sentences = [sentence for sentence in document.sentences if sentence.sid]
    sentences = {sentence.sid: sentence for sentence in named_sentences}
    if len(sentences) != len(named_sentences):
        raise ValueError(
            "semantic relation import requires unique supplied sentence IDs"
        )

    span_ids = {
        (sid, span["kind"], span["start"]): index
        for sid, spans in annotations
        for index, span in enumerate(spans)
    }

    def address(unit, kind):
        first = unit.morphemes[0]
        sid, _ = annotations[first.sentence.index]
        return {
            "kind": "span",
            "sentence": sid,
            "span": span_ids[sid, kind, first.index],
        }

    def add(layer, label, source, target, **properties):
        edges[source["sentence"]].append(
            {
                "layer": layer,
                "label": label,
                "source_span": source["span"],
                "target": target,
                **{
                    key: value for key, value in properties.items() if value is not None
                },
            }
        )

    def case_layer(case):
        return "bridging" if case in BRIDGING_CASES else "pas"

    def argument_key(case, target):
        if target["kind"] == "referent":
            return (case, "referent", ExophoraReferent(target["referent"]))
        if target["kind"] == "span":
            return (case, "span", target["sentence"], target["span"])
        return (case, "unresolved", target["reference"])

    for phrase in document.base_phrases:
        source = address(phrase, "knp.base_phrase")
        for kind, entities in (
            ("identity", phrase.entities),
            ("nonidentical", phrase.entities_nonidentical),
        ):
            for entity in sorted(entities, key=lambda item: item.eid):
                member = {
                    "entity": entity.eid,
                    "span": source["span"],
                    "membership": kind,
                }
                if entity.exophora_referent is not None:
                    member["referent"] = str(entity.exophora_referent)
                memberships[source["sentence"]].append(member)
        project_case_frame(
            phrase, annotations[phrase.sentence.index][1][source["span"]]
        )
        arguments = {}
        for case, case_arguments in phrase.pas.get_all_arguments(
            relax=False, include_optional=True
        ).items():
            for argument in case_arguments:
                target = (
                    address(argument.base_phrase, "knp.base_phrase")
                    if isinstance(argument, EndophoraArgument)
                    else {
                        "kind": "referent",
                        "referent": str(argument.exophora_referent),
                    }
                )
                arguments[argument_key(case, target)] = (
                    target,
                    argument.type.value,
                    argument.optional,
                )

        tagged = set()
        for relation in phrase.rel_tags:
            if relation.sid is None and relation.target == "なし":
                continue
            if relation.sid is None:
                target = {"kind": "referent", "referent": relation.target}
            else:
                sid = relation.sid or source["sentence"]
                sentence = sentences.get(sid) if relation.sid else phrase.sentence
                index = relation.base_phrase_index
                if (
                    sentence is None
                    or index is None
                    or not 0 <= index < len(sentence.base_phrases)
                ):
                    target = {"kind": "unresolved", "reference": f"{sid}/{index}"}
                else:
                    target = address(sentence.base_phrases[index], "knp.base_phrase")
            case = normalize_case(relation.type)
            key = argument_key(case, target)
            if not relation.is_coreference():
                tagged.add(key)
            add(
                "coreference" if relation.is_coreference() else case_layer(case),
                relation.type,
                source,
                target,
                mode=relation.mode.value if relation.mode is not None else None,
                argument_type=arguments.get(key, (None, None, None))[1],
                optional=arguments.get(key, (None, None, None))[2],
            )

        for key, (target, argument_type, optional) in arguments.items():
            if key not in tagged:
                case = key[0]
                add(
                    case_layer(case),
                    case,
                    source,
                    target,
                    argument_type=argument_type,
                    optional=optional,
                )

    for sentence in document.sentences:
        for clause in getattr(sentence, "clauses", []):
            for relation in clause.discourse_relations:
                add(
                    "discourse",
                    relation.label.value,
                    address(relation.modifier, "knp.clause"),
                    address(relation.head, "knp.clause"),
                    tag=relation.tag.value,
                    explicit=relation.is_explicit,
                )
    return edges, memberships


def project_case_frame(phrase, span):
    frame = phrase.pas.predicate.cfid
    if not frame:
        return
    annotations = span.setdefault("annotations", {})
    annotations["case_frame"] = frame
    raw = phrase.features.get("述語項構造", phrase.features.get("格解析結果"))
    if isinstance(raw, str) and raw.startswith(frame + ":"):
        unfilled = [
            fields[0]
            for slot in raw[len(frame) + 1 :].split(";")
            if len(fields := slot.split("/")) == 6 and fields[1] in ("U", "-")
        ]
        if unfilled:
            annotations["unfilled_cases"] = unfilled
