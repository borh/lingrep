# lingrep patterns language reference

Use `ling check --help` for the syntax summary. This reference covers
semantics and validation. The [tracked catalogs](../patterns/) supply
worked examples. See [grammar co-development](pattern-language-co-development.md)
before changing the language.

## Definitions

Bare definitions and explicit `pattern` declarations emit matches.
Use `fragment` to reuse a sequence, `test` to reuse a condition inside
brackets, and `set` to name a collection of values. Only `result` emits
matches in this catalog, even though both `result` and `ARU` can match
a single word.

```pattern
pattern result := ^ !preceded_by(そう) @ARU $.
fragment ARU := [@is_aru].
test is_aru := text in @spellings.
set spellings := {ある, 有る}.
```

A catalog contains declarations. A reference resolves across the whole
catalog and may point forward. Duplicate names, undefined references,
and cycles fail compilation.

A match and its captures belong to one sentence. Use
[scoped lookaround](#lookaround) to test neighboring sentences and an
[external join](cli-usage-guide.md#joining-annotated-relations-across-sentences)
to recover both endpoints of a cross-sentence annotation.

### Which matches a definition publishes

Select spans independently for each definition and sentence.

1. Apply `where` clauses and span constraints, then keep the longest
   passing span at each start. For `any_order`, select independently
   for each permutation.
2. Drop a span if another span starts strictly earlier and ends strictly
   later. Spans sharing a start or end survive this comparison.

Skip step 2 for definitions with a `where` clause, `within_span`,
`span_dependency`, or an `any_order` in their expanded body. Captures,
intersection, `measure`, `same_as`, and interpretations leave step 2
in effect. A reference expands only the target's token expression.

```pattern
paw := の | 猫 の 手.
run := a+.
object := h:[upos=VERB] []* d:[upos=NOUN] where $h -[obj]-> $d.
```

On `猫 の 手`, `paw` publishes the three-token span only. On `a a b`,
`run` publishes both spans ending at the second `a`. When `N2` is the
object of `V2` and `N1` of `V1`, `object` publishes `V1 V2 N2 N1`
and the nested `V2 N2`.

An emitted span must consume a token. Every record for a selected span
enters the [policy block](#policy-block). `--raw-matches` stops after
span selection. A [lexicon](#lexicons) publishes every member occurrence.

## Reserved names

Keywords are reserved only in the positions where they introduce syntax.
Use them as bare definition names, as in `schema := [].` and `group := [].`,
or as values in token tests such as `[text=where]`.

- In an expression, `preceded_by`, `not_preceded_by`, `followed_by`,
  `not_followed_by`, `any_order`, and `same_as` begin their construct, so
  `p := same_as.` is a syntax error. Reference a definition with one of these
  names as `@same_as`.
- After an expression, `where` and `measure` begin a clause, so
  `p := [] measure.` is a syntax error.
- A metadata key cannot be `key`, `skip`, `analyzer`, `vectors`, or `labels`,
  because each of these begins its own `KEY: value` entry.
- Inside a `defaults`, `bundle`, `schema`, or `policy` block, `end` closes the
  block.
- In a dependency constraint, `not` and `_` are keywords.

## Sets

A `set` binds a set of literals to an identifier so `in` and `not in` can
reference it: `set CONTENT := {動詞, 助動詞}.` then `[unidic.pos1 not in @CONTENT]`. A set is a value, not a
definition: it carries no metadata and emits nothing. It is scoped to the
accumulated catalog and resolves where a fragment reference does, so `@X` has
exactly one referent whichever kind `X` is.

## Similarity tests

`[unidic.orthbase near 研究 >= 0.6]` compiles to membership in the
file's values with cosine similarity of at least 0.6 to `研究`.
`not near` becomes `not in`, including present values without a vector.
For missing attributes, both operators fail.

Supply `--vectors` or `LINGREP_VECTORS_PATH`. A missing table or unusable
query vector produces `WordVectorUnavailable`. An unreadable or malformed
table produces `WordVectorTableUnreadable`. Separate the query word
from `>=` with whitespace. The threshold ranges from 0 to 1 with up to six
decimal places. Similarity is rounded to six places before comparison.

A text vector row has a value and finite components. Invalid magnitude
calculations are rejected. All-zero rows contribute no candidates.
A query word uses its first row and requires a nonzero vector. A
candidate value qualifies when any of its rows reaches the threshold.
`ling neighbors --min-similarity T` uses the same selection.
[Vector file and bundle formats](cli-usage-guide.md#sets-of-similar-words-ling-neighbors)

Declare `vectors: {resource: "NAME", blake3: "DIGEST"}` with a lowercase
64-digit BLAKE3 digest. Repeat it to admit alternatives. A different
digest gives `vectors_binding_mismatch`. A missing declaration gives
`vectors_undeclared`. Both are warnings. A saved link pauses execution
until the server has the recorded digest.

## Token tests

A `test` binds a token predicate to an identifier so `[…]` can reference it:
`test boundary := text=\u3000.` then `[!@boundary]`. Inside `[…]`, `&`, `|`,
`!` and parentheses form a complete Boolean algebra, binding `!` then `&` then
`|`. Like a set, a test is a value, not a definition: it carries no metadata and
emits nothing. It shares the one `@` namespace.

`!` is a true complement, which differs from `!=`. `!(unidic.pos1=動詞)` holds
for a token with no `unidic.pos1`; `unidic.pos1!=動詞` does not, because a token
lacking an attribute satisfies neither polarity of any operator. `!` takes only
`(…)` or `@name`, so a complement is always marked by parentheses or a
reference (`!unidic.pos1=動詞` is a syntax error).

A `[…]` is normalized to disjunctive normal form. Two budgets apply, each with
its own diagnostic: `TokenTestTooComplex` reports the branch count, and
`TokenTestExpansionTooLarge` reports the node count reached while substituting
`test` references, charged both per token test and across the whole catalog.

With the UniDic CWJ 202512 dictionary, `[unidic.lemmaid=28806]` matches
猫 by its UniDic lemma ID. The ID is a scalar string from the dictionary and
can be used as a `summarize` key. Unknown words and entries that lack an ID
have no `unidic.lemmaid`. Rebuild a prepared corpus to add the field to an
artifact created before this attribute was available.

### Literal parameters

A named test or fragment can take one scalar literal argument.

```lingrep
test aux(ending) := unidic.pos1=動詞 & lemma=${ending}.
fragment aspect(ending) := [unidic.cform~連用形] て [lemma=${ending}].
p := [@aux(=仕舞う)] @aspect(=置く)::ending.
```

Write `(=value)` immediately after the name to pass the argument. A reference
followed by a group, such as `@f(犬)+`, still matches `@f` followed by one or
more occurrences of `犬`. Within the declaring body, use `${name}` with `=`,
`!=`, `~`, or `!~`. The parameter is local to that declaration. The argument
uses the same escapes as an inline literal and undergoes the receiving
attribute's usual normalization. Named inclusions retain their capture paths.
An anchor's `exclude` can name a fragment that supplies the literal argument.

### Match-local value variables

Use `${?name}` in a positive scalar equality to match the same attribute value
across tokens.

```lingrep
p := unit:[upos=ADV & lemma=${?form}]
     (と [upos=ADV & lemma=${?form}]){2,4}.
```

The first successful test binds the scalar along its candidate path. Later
tests compare against that value, including in bounded repetitions. Each
alternative starts with the incoming binding. Missing values fail the test,
and binding a string-set attribute is an error. Project a capture to publish
the value as evidence.

Each name binds independently. For example, the following pattern accepts
an A B A B sequence and rejects A B B A when the lemmas differ.

```lingrep
pair := [lemma=${?x}] [lemma=${?y}] [lemma=${?x}] [lemma=${?y}].
```

A bracket may use one variable equality in a conjunction. Reserve variable tests for the emitting
definition itself, outside reusable tests, fragments, negation, disjunction
within a bracket, lookaround, intersection, `any_order`, and unbounded
repetition. A definition with a variable cannot be included by reference.

### Attribute keys

Use a portable key, UD feature, or provider key. Omit whitespace and
comments within the key.

- a portable key: `text`, `surface`, `lemma`, `norm`, `upos`, or `xpos`;
- a UD feature: `feat.Name` or `feat.Name[layer]`, where `Name` starts with an
  uppercase letter and continues with letters and digits, and `layer` is
  lowercase letters and digits starting with a letter;
- a provider key: two or more `.`-separated segments, each a lowercase letter
  followed by lowercase letters and digits, such as `unidic.pos1`. The first
  segment cannot be a portable key or `feat`, so `text.x` is a syntax error. In
  a `key:` capture projection the first segment also cannot be `first`,
  `last`, or `span`, which `$c.first.norm` reads as the capture component.

### CoNLL-U annotations

CoNLL-U word rows expose additional keys on demand. A key can be valid
even when no word in the corpus has a value for it. After a complete
scan, `ling matches` and `ling summarize` report
`warning[attribute_unobserved]` for each referenced key that had no value
on any scanned word, and name the definitions that test it. Check the spelling and
case of the key. If you used `--where`, the key may occur outside the
selected sentences. Sampled runs and searches that stop at `--limit`
skip this check.
Missing values follow the usual absence rules. A projection can request up to 255 keys including display
and execution fields. The stored token schema and its digest stay unchanged.

| CoNLL-U entry | LX test | Meaning |
|---|---|---|
| `Number[psor]=Plur,Sing` | `[feat.Number[psor] has Sing]` | One member of a layered FEATS value |
| `Clitic=Yes` in FEATS | `[feat.Clitic has Yes]` | A corpus-specific feature |
| `Lang=ja` in MISC | `[misc.lang=ja]` | One distinct value for Lang |
| `Tag=a\|Tag=b` in MISC | `[miscset.tag has b]` | One of several values for Tag |
| `SpaceAfter=No` | `[misc.space.after=No]` | A word-level spacing annotation |

To group by a complete FEATS value, use `featvalue.verb.form` for
`VerbForm` or `layer.psor.number` for `Number[psor]`. For example,
`key: [$w.layer.psor.number]` groups `w:[feat.Number[psor] has Sing]`
under the recorded value, so `Plur,Sing` and `Sing` form separate groups.
Conflicting entries for one feature have no scalar value.

For `misc.` and `miscset.`, each dotted segment starts an uppercase
letter in the original name. For example, `misc.m.seg` reads `MSeg`.
Names outside this convention use `raw.x` followed by lowercase hexadecimal
UTF-8 bytes. Thus `misc.raw.x6c616e67` reads lowercase `lang`, distinct
from `Lang`. Completion supplies the encoded key. The first equals sign
separates name and value. Commas and additional equals signs stay in
the MISC value. Use a scalar key such as `key: [$w.misc.lang]` for
grouping. If a word has conflicting values for Lang, the scalar is
absent and `miscset.lang` still exposes each value.

`conllu.feats` and `conllu.misc` retain the original entries as sets,
including bare MISC items. These sets preserve neither order nor duplicate
multiplicity. Use these keys for names exceeding the 255-byte LX key
limit or for records without a recognized structure.

When `MSeg` and `MGloss` have corresponding hyphen and equals boundaries,
`morph.segment` and `morph.gloss` expose their members. For example,
`[morph.gloss has PL]` matches a plural gloss. Two membership tests on
the same word may refer to different morphemes.

Use `morph.pair` to require a segment and its gloss at the same position.
For `MSeg=dog-s|MGloss=dog-PL`, `[morph.pair has s:PL]` matches and
`[morph.pair has dog:PL]` does not. Each value joins the segment and
gloss with a colon. In the segment, a literal backslash or colon carries
a backslash prefix. The Workbench writes the LX escapes for you.
Missing or mismatched boundaries leave the pair set empty. The original
entries remain searchable in `conllu.misc`.

For Japanese `UnidicInfo`, the ten-column CSV layout provides
`unidic.lform`, `unidic.lemma`, `unidic.orth`, `unidic.orthbase`,
`unidic.pron`, `unidic.pronbase`, `unidic.form`, `unidic.formbase`,
`luw.reading` and `luw.lemma`, in order. Empty cells are absent.
Packed long-unit rows with aligned semicolon-separated components use
`suw.*` sets for the first eight columns, for example
`[suw.lemma has 感]`. When escaped components are ambiguous or component
counts do not match, decoding falls back to the original entry.

In short-unit treebanks, each component word can carry the same long-unit
lemma. Use an annotated whole span to count the compound once.

```pattern
component := [luw.lemma=圧力勾配].

within_span: {kind: "luw", position: "whole"}
compound := [luw.lemma=圧力勾配]+.
```

### Attribute modes

`=` and `!=` take literals only, `in` and `not in` take sets, and `~` and `!~`
take a literal (substring containment) or a regex (substring search).

Separate the attribute and word operators with whitespace, as in
`[upos not in {VERB, AUX}]`. Inside sets, a `#` comment between members
continues to the end of its line. In `[miscset.tag has any]`, `any` is a
literal. In `[miscset.tag has any @TAGS]`, it introduces the set.

String-set attributes use `has` and `not has` with one literal, or `has any` and
`not has any` with an inline or named set. The scalar modes are rejected for them
at schema binding, except `~` and `!~`, which read either kind. Over a set they
are existential, as `has` is: `~` holds when some entry satisfies it, `!~` when
none does. Use `~` to find a MISC entry by prefix, such as GiNZA's `Inf=`.

A leading slash after `~` or `!~` opens a regex. Close it on the same
line. Use `\n` inside a regex to match a line feed. Write
`[lemma ~ \u002Ftmp]` for a literal substring beginning with a slash.
An exact slash literal such as `[text=/]` needs no escape.

Regex values use Rust `regex` syntax, not PCRE, and match one attribute value; an
invalid regex is `InvalidRegex`. A regex operand with `=` or `!=` is a compile
error; use `~`, or anchor it as `~ /\A(?:…)\z/` for a whole-value match. A token
lacking the attribute satisfies neither polarity of any of these modes. `[]` is
the any-token predicate: it constrains nothing and so matches every token,
including one with no attributes set.

Combine attributes with `&`, `|`, `!` and parentheses. `;`, `:` and implicit
adjacency are syntax errors.

### `text` and `surface`

`surface` preserves the source spelling, including CoNLL-U FORM.
`text` is the folded match key.

1. Remove variation selectors U+FE00..U+FE0F and U+E0100..U+E01EF.
2. Widen U+FF61..U+FF9F. Compose dakuten and handakuten onto the
   preceding kana where possible, or use U+309B and U+309C.
3. Map U+FF5E to U+301C.
4. Compose to NFC.
5. Map U+FF01..U+FF5D to U+0021..U+007D. Preserve U+3000.

The compiler folds literals used with `text`, including named-set and
lexicon members. Spellings with the same key are one member in a
`text` set. `FoldedLiteral` reports changed spellings. A lexicon emits
the authored member. Other attributes use the literal normalization
described below. `surface` literals use exact comparison.

Regex source stays as written. `RegexNotFolded` identifies a literal
character in the source that would change under folding. Escape
spellings are outside that check. Write regexes over folded `text`, or
match exact spelling with `surface`. Use bracketed `text` tests for
bare-element spellings that fold.

Vibrato and Sudachi retain full-width ASCII and preserve compatibility
ideographs in dictionary surfaces that contain them. The published
`text` still uses the match key. If a query reports `text_unfolded` for
an artifact, or if the artifact lacks `surface`, rebuild the artifact
from source.

### Unquoted values and escapes

Use unquoted attribute literals. Write `\uXXXX` for a code point
represented by four hexadecimal digits and `\\` for a backslash. For
example, `[text=a\u002eb]` matches the literal `a.b`. Bare dots and
parentheses are invalid in literals. Regex operands use regex escapes.

`&` separates adjacent predicates. Insert spaces around `|` in a
disjunction, as in `[text=a | text=b]`, or write `\u007C` for a literal
pipe. `PipeInBareValue` identifies the unspaced spelling. Use
`\u0022` for an ASCII quote. `QuotedAttributeValue` also identifies
typographic quote forms and reports their escapes.

The compiler applies NFC to literals, sets, and lexicon members, except
in `surface` comparisons and span property tests. `NormalizedLiteral` reports the spelling
change. Duplicate decoded set members fail compilation. Distinct
members with the same NFC form are valid for exact spelling comparisons and
collide on a normalized reference. A `text` fold can merge distinct
NFC spellings into one match key.

Regex source is preserved. The compiler reports `RegexNotNfc` for a
non-NFC regex. Syntax uses ASCII punctuation. Syntax diagnostics show
ASCII replacements for full-width punctuation and U+3000 in the error
span.

## Operators and precedence

Quantification binds more tightly than sequence, sequence more tightly than
expression intersection, and intersection more tightly than alternation.
Grouping parentheses affect precedence only. A named group `(?<name> …)` is an observable
capture with a half-open span. A quantifier repeats its complete operand,
including a group or a referenced definition.

Use `v:[upos=VERB]` to name one token. The equivalent group is
`(?<v> [upos=VERB])`. In `v:[]+` the quantifier repeats the capture and
`$v` holds the last token. Use `(?<phrase> []+)` to capture the whole span.
In a dependency arrow, `o:[upos=NOUN]` names the matching node without
extending the surface span.

A bare capture reference such as `$v` reads a capture declared in its own
definition. To read a capture declared directly in an included definition,
name that inclusion with `@F::left` and refer to `$left::v`. Each instance
name identifies one written inclusion and must be unique within the
definition. A nested inclusion's captures stay private to its immediate
caller. The same scope applies to `where`, `measure`, `interpret`, `key:`,
`tags:`, and `transform:`. For example, `$left::v.unidic.lemma`
projects the named instance's capture. Match records retain their
expansion paths such as `p/F#1/v`.

Alternatives can share a capture name when each branch binds it. For
example, `(?<x> 猫) が 来る | 来る (?<x> 猫)` exposes one `$x`.
The span comes from the branch that matched. After the alternation, its
allowed widths include the widths from every branch. A dependency endpoint
therefore requires every declaration of the shared capture to cover exactly
one token. A name declared once may still be absent in another branch.

If a capture completes more than once on the successful path, its binding
is the last span that it captured. An iteration that skips it leaves the previous
span available. The binding is absent if the capture never completes.
`same_as` reads the current span at that point in the expression.
`where`, the match record, and publication policy read the final span.
In a key projection, `first` and `last` select a token within that span.

`same_as($name)` consumes a span equal to the capture's; the capture must be
1–8 tokens and definitely assigned, and one definition may reference one capture.
`by` is any token attribute name (default `text`).

`any_order((?<a> E), (?<b> E), ...)` binds two or more distinct, named,
statically one-token nodes in every surface permutation, with implicit unbounded
`[]*` gaps and no outer gap. Longest passing selection is independent per
permutation. An operand cannot reference a sibling's capture; captures
established before the construct remain available. The permutation count is
bounded by the expansion-work compile budget, not by a fixed token distance.

At match time, broad operands can produce many placements for the same
span. If candidate generation exhausts the sentence budget, the query
fails with `candidate_search_limit`. Narrow the operand predicates to
reduce the number of placements.

### Intersection (`&`)

Between expressions, `&` is intersection: `E1 & E2` matches where every operand
accepts the same span. Inside `[…]` the same glyph is attribute conjunction.
Intersection is commutative, associative and idempotent on candidate spans.
It runs before [span selection](#which-matches-a-definition-publishes).

For example, on the tokens 猫 の 手, `a` selects `[0, 3)` and `b` selects
`[0, 1)`. The intersection selects `[0, 1)` because both expressions accept
that candidate. With `--raw-matches` alone, a join of the two definitions'
output on equal spans returns no rows. Add [`--candidates`](cli-usage-guide.md#inspect-candidate-spans-and-successful-matches) to export both spans of `a`.

```pattern
a := 猫 | 猫 の 手.
b := 猫.
both := @a & @b.
```

Express a length bound over a variable-length shape with `&` rather than
enumerating branches by hand: `( @nbgap* @bnd @gap* ) & []{1,8}` states one bound
where multiplication through the concatenation would give an alternative per
position in `patterns/argument-structure/double-wo.lx`.

The compiler rejects three constructs:

- An intersection whose operand widths are disjoint (`EmptyIntersection`).
  Overlapping widths are accepted even when no span matches both.
- A capture or a `same_as` inside any operand. A capture on one side would make
  `A & B` and `B & A` emit different records.
- `&` inside a lookaround body (`IntersectionInsideLookaround`). A lookaround
  inside `&` is allowed.

## Lookaround

`^` and `$` assert sentence-slice boundaries. `preceded_by(E)` tests
whether `E` ends at the current boundary and `followed_by(E)` tests
whether it starts there. Write `!preceded_by(E)` or `!followed_by(E)` for
the corresponding negative assertion. The spellings `not_preceded_by(E)`
and `not_followed_by(E)` are equivalent. A separate `not` in the pattern
body matches the literal word. All four consume zero tokens and accept regular
expressions with nullable and nested bodies. Captures and `same_as`
inside a lookaround are invalid.

The default window is one sentence. `within=document` allows neighboring
sentences in the same document.
`within=KIND` uses the same innermost division of that kind. A sentence
without that division keeps its own scope. A scoped body requires a maximum
width and cannot contain lookaround. Anchor exclusions also reject
scoped lookaround, including through references. Anchors inside scoped
bodies match boundaries between sentences.

Missing division kinds restrict the window to the current sentence.
`matches` and `summarize` report `division_unavailable`, except when a
direct match stops at its limit. The browser and `explore` omit that
warning. The sample preview treats lines as one document without
divisions. Skipped sentences split the window. Retained sentences,
including empty ones, count toward the tokenized byte budget. If retained
sentences exceed the budget, the query fails.

Nullable fragments are valid. An emitting pattern must consume a
token, and a quantifier cannot repeat a nullable expression.

## Sentence spans

An emitting pattern can require its consumed tokens to lie inside one
sentence-local annotation. The kind is supplied by the corpus. With overlapping
annotations, any single annotation satisfying all fields is a witness.

```pattern
within_span: "bunsetsu"
in_chunk := [upos=NOUN]+.

within_span: {kind: "bunsetsu", label: "NP", position: "whole"}
noun_chunk := []+.

within_span: {kind: "bunsetsu", capture: "v", position: "head"}
chunk_head := v:[upos=VERB] []?.

span_dependency: {kind: "bunsetsu", dependent: "d", governor: "g"}
chunk_edge := d:[upos=NOUN] []* g:[upos=VERB].
```

`position` defaults to `"inside"`. Use `"whole"` for the exact annotated
interval and `"head"` for its single head token. `capture` limits the
condition to that named capture. For a dependency, each capture must be
nonempty and wholly inside its respective span, and the dependent span must
point directly to the governor span. A missing span, label, head, capture or
edge required by the query yields no witness. These annotations filter each
candidate before [longest-match selection](#which-matches-a-definition-publishes). Sentence anchors and lookaround
still use the sentence context. Token-level `where` constraints can be
combined with both annotations. A reference to a definition expands its token
expression. Its emission constraints apply when that definition emits.

A `defaults` block may supply `within_span` or `span_dependency`, which then
applies to every pattern and to no fragment or lexicon; `within_span: none`
removes it from one pattern. Either annotation written on a fragment or a
lexicon is a compile error (`InvalidPolicyValue`).

### Paths between annotated spans

Use `where span(layer, path)` for annotated spans. Each arrow follows
one link and points from governor to dependent. The body sets token order.

```pattern
subject_phrase := noun:[upos=NOUN] []* verb:[upos=VERB]
  where span(bunsetsu, $verb.head@VP -> $noun.head@NP),
        $verb -[nsubj]-> $noun.
```

A capture uses `.inside` by default. Use `.whole` for the full interval.
Use `.head` for the head token when the capture can match one token.
Add `@label` for an exact phrase label. Quote labels containing punctuation
or leading or trailing spaces. Layers may be identifiers, dotted names,
or strings.

Put property tests in brackets on a span operand. Join them with `&` to
require one span to pass every test. Different entries on that span can
satisfy different tests. `feature` and `unfilled_case` can repeat.
`memo`, `dependency_type`, `case_frame` and `head_source` are optional
single values.

| Test | Passes when at least one value… |
| --- | --- |
| `feature="hidden"` | equals the literal |
| `memo ~ "draft"` | contains the literal substring |
| `memo ~ /^draft/` | matches the Rust regex |
| `head_source in {declared, derived}` | equals an inline member |
| `feature in @ROLE` | equals a member of the named set |

Use `!=`, `!~` or `not in` to require **no matching value**. A span with
both `hidden` and another feature fails `feature!="hidden"`. A span with
no features passes it. The span itself must still exist. Token attributes
differ here. Missing token fields fail both polarities and token string
sets use `has any`.

Each comparison preserves the decoded spelling. Quote punctuation in
inline members, as in `feature in {"function=SBJ", "function=OB1"}`.
Named sets use the usual set declaration syntax. Quoted search strings
are literal, including slashes. Regexes search within each value unless
anchored. In this NPCMJ example, the anchors exclude only a complete
direct-child annotation with the trace marker `*T*`.

```pattern
set ROLE := {function=SBJ, function=OB1}.
argument := (?<a> []+) where span(phrase, $a.whole[feature in @ROLE]).

gapless := (?<c> []+) where span(npcmj.phrase,
    $c.whole[feature="category=IP-REL" & feature !~ /\Acovert=\S+ \*T\*\z/]).

parallel := d:[] []* g:[]
  where span(bunsetsu, $g.head -["P"]-> $d.head[feature="並列"]).

unfilled := p:[lemma=読む]
  where span(knp.base_phrase, $p.head[unfilled_case="ニ"]).
```

A labeled arrow tests the dependency type on its dependent span. KNP
records `D`, `P`, `A`, and `I`. The arrow requires a governor link.
An explicitly annotated root can still satisfy an operand's
`dependency_type` predicate.

For a phrase inventory, ordinary selection keeps the longest passing interval
at each start. To include shorter nested phrases starting at the same token,
use `ling --json matches --raw-matches --candidates` with a whole-span capture
such as `(?<c> []+) where span(npcmj.phrase, $c.whole[feature="category=IP-ADV" & feature="function=CONJ"])`.
Count the match records. Two annotations over the identical token interval
still yield one interval.

Use `<- @label ->` for two distinct children of the same parent span.
Two parents with identical labels still count as different parents.
To reverse the word order, swap the captures in the body.

```pattern
pair := a:[] []* b:[] where span(phrase, $a.head@NP <- @S -> $b.head@VP).
```

Two edges in one path share the middle span. Separate clauses match
witnesses independently, so overlapping spans can satisfy separate
constraints on one capture. Span-only clauses use the span layer
without requiring token dependency attributes. When all sentences
lack the layer, CLI queries report `span_kind_unavailable`.

The metadata form `span_dependency: "bunsetsu: $v.head -> $n.head"`
uses the same path matching. The metadata path ignores whitespace
around its punctuation. Every step requires a recorded governor
link.

### Alternate morpheme readings

Use `alternate($word, [lemma=北 & juman.posid=6])` in a `where` clause
to test alternatives attached to a single captured token. One alternate
must satisfy every predicate. The match emits the original token once.
The available alternate fields are `lemma`, `juman.reading`,
`juman.posid`, `juman.subposid`, `juman.ctypeid`, `juman.cformid`,
and `juman.semantics`. Use ordinary token predicates for the selected
reading.

```pattern
can_read_as_north := word:[]
  where alternate($word, [lemma="北" & juman.posid=6]).
```

### Document relations

Use `where relation(layer, edge)` to follow one imported annotation edge
within a document. The layers are `pas`, `bridging`, `coreference` and
`discourse`. PAS, bridging and coreference anchor in `knp.base_phrase`.
Discourse anchors in `knp.clause`. Use a quoted label or `*` for any label.

```pattern
object_predicate := predicate:[lemma=読む]
  where relation(pas, $predicate.head -["ヲ"]-> _).

object_argument := argument:[lemma=本]
  where relation(pas, _ -["ヲ"]-> $argument.head).

object_link := predicate:[lemma=読む]
  where relation(pas, $predicate.head -["ヲ" & argument_type=O as $case]-> argument:[]).

book_object := predicate:[lemma=読む]
  where relation(pas, $predicate.head -["ヲ"]-> argument:[lemma=本]).

author_subject := predicate:[lemma=読む]
  where relation(pas, $predicate.head -["ガ" & referent=著者]-> _).
```

Use `& property=value` after the edge label to qualify the same edge.
PAS and bridging support `argument_type`, `mode`, `optional`, and
`referent`. Coreference supports `mode` and `referent`. Discourse
supports `tag` and `explicit`. `referent` names an external endpoint
such as `著者`, `読者` or `不特定:人`. Quote a value that contains `:`,
as in `referent="不特定:人"`.
Use `true` or `false` for `optional` and `explicit`. Missing properties
fail the test.

One endpoint is a capture in the pattern body. It supports `.inside`,
`.whole`, `.head`, and `@label` as in span paths. Put the capture on either
side of the arrow to select outgoing or incoming links. The other endpoint
can be in the same sentence, in another admitted sentence in the document,
or an external referent such as `著者`. Unresolved references supply no
witness. Coreference follows the explicit imported edge in its recorded
direction.

A token test on the other endpoint, as in `argument:[lemma=本]`, checks
the head word of a span endpoint, wherever the endpoint's sentence is in
the document. A span without a head word, and an external referent, fail
any test other than `[]`.

Use `not relation(pas, $p.head -["ガ"]-> _)` to require an annotated
predicate without a matching outgoing link. Put the capture on the right
to check incoming links. Negation accepts the same label and property
filters and cannot bind an edge or peer. It checks resolved links in scope,
including external referents. An unresolved or out-of-scope link supplies
no witness. The anchor must match a span and the sentence must have a
relation record covering the layer or an incident edge in that layer.
A record without a list of observed layers leaves the layer unrestricted.

Use `_` to test whether an edge exists. Use `argument:[]` for one
assignment per distinct endpoint, or add `as $case` for one per edge,
including parallel edges between the same endpoints. These assignments appear in `graph_bindings`
with `binding_kind: "document"`. A span endpoint is identified by corpus
sentence ordinal and zero-based span ID. An edge includes its corpus ordinal,
layer, label, endpoints and available source metadata. Body captures and
the match's surface remain in the anchor sentence.

A relation constraint filters candidates before longest-match selection.
Sentence scope and sentence exclusion lists apply to both ends of a link.
Use a prepared corpus or pass the annotated CoNLL-U file to `ling matches`
or `ling summarize`. For a file query, lingrep builds and removes a
temporary corpus with the same build limits as `ling corpus build`.
[Import annotations from KNP or KWJA](cli-usage-guide.md#import-named-entities-and-clauses-from-kwja-or-knp).

### Shared entities

Use `same_entity($mention.head, peer:[])` to find other mentions
with the same resolved identity. The captured mention is anchored in a
`knp.base_phrase`. You can use `_` to test existence. Two mentions can
share an entity through links via other mentions. Use
`membership=nonidentical` to select pairs in which at least one mention
has nonidentical membership in the shared entity.

```pattern
other_mentions := mention:[lemma=太郎]
  where same_entity($mention.head, peer:[]).
```

A token test on the peer, as in `peer:[lemma=彼]`, checks the head word
of the other mention. A named peer appears in `graph_bindings` as a
document span endpoint.
The same scope and sentence exclusions apply to both mentions.
`relation(coreference, ...)` queries explicit edges, including their
direction and recorded mode.

## Dependency constraints

For a sentence with dependency annotations, a query can use one basic tree
and one enhanced graph. To compare two annotations of the same sentence,
run a query against each and join the results by sentence and word ID
after verifying that the token sequences align.
[Comparing one query across UD and SUD](paired-treebank-comparison.md) shows
the alignment checks and the join.

### Start with the word to return

For a single direct basic edge, put the token test for the result on the
left. The arrow points from head to dependent regardless of word order.
These searches require a corpus with `dep.head` and `dep.rel`.

```pattern
has_object := [upos=VERB] -[obj]-> _.
nominal_object := [upos=NOUN] <-[obj]- [upos=VERB].
object_pairs := [upos=VERB] -[obj]-> o:[upos=NOUN].
```

For a verb with two noun objects, `has_object` returns the verb once.
`nominal_object` returns each noun. `object_pairs` returns the verb twice
with a different `$o` each time. The left word defaults to `$focus`,
so another node of the same definition cannot be named `focus` unless the
left word has its own name.
Name it explicitly to keep a projection such as `$verb.lemma`. On the
right, `_` accepts any word and `[TEST]` restricts the word. An incoming
arrow binds the governor as `$head` unless you supply its name. A named
node can be read in `key:`.

```pattern
key: [$verb.lemma]
with_object := verb:[upos=VERB] -[family(obj)]-> _.
```

Use `obj` for that exact relation, `obj:*` for its subtypes only, and
`family(obj)` for both. A family tests a single label. It excludes unrelated
labels such as `object`. A named set can combine families and exact labels,
as in `set ARGUMENT := {family(nsubj), family(obj), iobj}.` Only a relation
bracket interprets these members as relation tests. In an attribute test,
a set still contains literal values.

An exact enhanced label can contain multiple colon-separated parts,
including Unicode letters, as in `obl:před:ins`.

### What a dependency match establishes

In [the relative clause searches](../patterns/processing/reading-predictors.lx),
`not $verb -[family(nsubj)]-> _` checks for the absence of an annotated
nominal subject on the basic layer. An omitted argument or a gapless
adnominal clause can also pass that test. The catalog records a
`gap_candidate` interpretation for review. A passive subject can be a
patient, so the grammatical relation alone does not establish agency.

A repeated `$argument` requires the same node. The comparison
`$s.lemma = $o.lemma` tests lexical equality and permits different words
with different referents. Use an entity annotation to test coreference.
A shared argument in [enhanced dependencies](../patterns/dependency-structure/enhanced-propagation.lx)
can have several governors even when only one appears in the basic tree.

### Combine constraints with where

Use explicit captures and `where` for sequences, multiple edges,
negation, counts, paths or enhanced dependencies. In this form write
the head first.

An emitting pattern may close with a `where` clause of comma-separated
dependency-edge constraints over its named captures:

```pattern
pattern sov := s:[dep.rel=nsubj] []* o:[dep.rel=obj] []*
               v:[upos=VERB]
  where $v -[nsubj]-> $s, $v -[obj]-> $o.
```

When dependent identity is irrelevant, `_` tests existence without introducing a
capture: `$v -[family(obj)]-> _` holds when some matching direct dependent exists,
and `not $v -[family(obj)]-> _` holds when none exists. The anonymous form
keeps each matching assignment once even when several tokens witness the edge.
Both polarities fail unless every token in the supplied sentence slice carries
usable scalar `dep.head` and `dep.rel` values with an in-range head, so an
incomplete parse never counts as evidence of absence. `_` binds no capture.

`not`, `_`, and `where` are contextual: `not := [].`, `_ := [].`, `where := [].`,
`[text=not]`, `[text=_]`, and `[text=where]` remain legal outside this position.

### A token test in dependent position

A bracketed token test in dependent position is a constrained anonymous form:
`$v -[family(obj)]-> [upos=PRON]` holds when some matching dependent satisfies the
ordinary one-token Boolean test. `not $v -[family(obj)]-> [upos=PRON]` holds when
none does, but only when every edge-compatible dependent supplies every attribute
referenced by the normalized test. A missing required value makes the negative
constraint fail; missing values on other dependents or labels are irrelevant. In
the positive form, a dependent missing a value is not a witness. Named tests and
sets keep the ordinary DNF and substitution budgets. Neither polarity assigns or
publishes the dependent, and both require the complete basic-dependency
observation described above.

A word bound by a graph edge can head a basic dependent test. For example,
this search returns one record per object with a を marker, even if the
object has several qualifying markers.

```pattern
pattern marked_object := v:[upos=VERB]
  where $v -[obj]-> n:[], $n -[case]-> [text=を].
```

Use `not $n -[case]-> _` for an object with no case dependent, or
`count($n -[case]-> []) as $k` to publish a count for each object.
The clauses may appear in either order. An enhanced empty node cannot
head a basic edge, even for negation or a zero count.

### Counting direct dependents

A count after a dependent test selects the head once for the qualifying count.
Use `{2}` for exactly two, `{1,3}` for one through three, or `{2,}` for at
least two. Use `[]` to count every word with a matching relation.

```pattern
pattern two_nominals := v:[upos=VERB]
  where $v -[*]-> [upos in {NOUN, PROPN, PRON}]{2}.
```

Each dependent word contributes at most one, including when it satisfies two
branches of the token test. A root attachment contributes no dependent.
A count is unknown when the sentence has no usable basic parse, or when an
edge-compatible word satisfies no alternative of the test and lacks a scalar
attribute that the test reads: with `lemma` missing, `[lemma=本]` is undecided. A
word without a string-set attribute holds no member of it, so
`[feat.Case has Nom]` is false there and the count stays known. An unknown
count satisfies no range, including `{0}` and `{0,}`. Write a range directly
without `not`.

To group heads by the number of matching dependents, write
`count(EDGE) as $n` and use the bare binding in `key:`. For example,
`where count($v -[obj]-> []{1,}) as $n` requires at least one object.
Without the range a verb with no objects still matches and binds zero.
The alternative spelling `where $v -[obj]-> [] as $n` also binds a count.
To bind the object itself, use `where $v -[obj]-> o:[]`.

For a named count, each matching occurrence carries
one JSON binding of kind `count` with an integer, including zero, or `null`
for an unknown count. An unknown value leaves the key unfilled.

```pattern
key: [$nominals]
pattern nominal_load := v:[upos=VERB]
  where count($v -[*]-> [upos in {NOUN, PROPN, PRON}]) as $nominals.
```

### The captured form

`$head -[labels]-> $dependent` holds when the dependent token's `dep.rel` is
matched by the bracket and its `dep.head` designates the head capture's token.
Both operands must be captures of statically exactly one token, except for the
binder form below. A fragment may not declare a clause, an operand may not
reference itself, and each violation has its own diagnostic.

`not $head -[labels]-> $dependent` holds when both captures bind and no matching
edge connects their final token assignments. It requires the complete
basic-dependency observation described above.

### A graph-node binder at one endpoint

A positive basic edge can introduce one `name:[TOKEN_TEST]` binder
for a word anywhere in the sentence. It has no surface span. Use a
one-token surface capture or a graph node bound in the same clause at
the other endpoint. A binder that begins a constraint cannot be named `count`,
`span`, `relation`, `alternate`, `same_entity`, `next_word` or
`basic_head`, because each of these names begins another `where` form.
Use `$name` in other constraints, including negated edges. You can
write them in either order. For example, in
`where $o -[nmod]-> n:[], $v -[obj]-> o:[]`, the second constraint
binds the object used by the first. Each chain of bindings must reach a
surface capture.

```pattern
key: [$h.lemma, $d.dep.rel, $d.lemma]
pattern edge := d:[] where h:[] -[*]-> $d.
```

Each assignment is a separate match. A root attachment or unusable
HEAD supplies no edge. Basic binders bind distinct words and exclude
the word of every capture that a basic `where` clause of the definition
names as an endpoint, whichever form the clause takes. For key
projections, see [graph node values](#enhanced-graph-constraints).

`-[*]->` matches any present label and stands alone. Join literal labels,
set references, or subtype wildcards with `|`. `obl:*` matches
subtypes only. Use `family(obl)` or `obl|obl:*` for the base and its subtypes.
A dependent's `dep.rel` is the matched basic label. A head-only
binding's `dep.rel` describes its own incoming relation.

If evaluation exceeds the sentence graph budget, the query fails with
`graph_assignment_limit`. Narrow predicates or order the binders to
reduce enumeration.

### SUD deep features on dependency edges

CoNLL-U input can carry a SUD relation such as `comp:aux@pass` in DEPREL or
DEPS. The reader retains the complete relation. A qualified term separates
the label `comp:aux` from the deep feature `pass` for matching.

```pattern
key: [deep($d.dep.rel)]
passive := h:[upos=VERB] where $h -[comp:aux@pass]-> d:[upos=AUX].

key: [$e.rel, deep($e.rel)]
other_aux := h:[upos=VERB] where $h -[enhanced comp:aux@!pass as $e]-> d:[upos=AUX].
```

`comp:aux@!pass` requires an observed `comp:aux` edge that has another deep
feature or has no deep feature. `*@pass` and `*@!pass` allow any label and
`comp:*@pass` allows any `comp` subtype. Qualified terms can be joined by `|`
and written as unquoted members of a `set`. `comp*@pass` tests the feature on the base and all subtypes. A standalone `@NAME` still refers
to a set. Plain exact terms still compare the complete relation, so `comp:aux`
matches the unmarked value. A plain subtype wildcard still matches any
nonempty subtype suffix, including one followed by a deep feature.

A deep feature is one lowercase ASCII name beginning with a letter and
continuing with letters, digits or underscores. An empty or malformed suffix
after `@` satisfies neither kind of qualified term. `deep($d.dep.rel)` reads
the feature from a dependent word's basic relation, and `deep($e.rel)` reads
it from the named enhanced edge. A missing feature makes the record unkeyable.
The ordinary relation projections retain the full label, including `@pass`.

A multi-label bracket is one disjunctive constraint, not an independent count for
every member. Candidates admitted by its labels compete in the definition's
[match selection](#which-matches-a-definition-publishes), so a key's published count can change when
sibling labels are added to or removed from the bracket. For a keyness table
whose rows must be each label's own pattern count, generate one definition per
label. `matches --raw-matches` bypasses catalog policy; it does not expose
candidates lost at matcher selection, and `summarize` has no raw mode.

### Order constraints between `where` nodes

`$a < $b < $c` in a `where` clause requires each named node to precede the next
in sentence order. Other words may intervene. This operator corresponds to `<<` in
[Grew](https://grew.fr/doc/request/), where `<` requires adjacency.
For adjacent surface words in LX, write `a:[] b:[]` in the pattern
body without a skip rule. Each operand of `<` must be a capture with a
fixed width of one token or a graph-node binder declared anywhere in
the clause. When two binders have the
same test, relation and head, a pattern matches each pair of words twice, once
for each assignment of the words to the binders; an order constraint between
the binders keeps one of the two matches:

```pattern
key: [$v.lemma, $a.lemma, $b.lemma]
pattern two_objects := v:[upos=VERB]
  where $v -[obj]-> a:[upos=NOUN], $v -[obj]-> b:[upos=NOUN], $a < $b.
```

An order constraint compares enhanced empty nodes in CoNLL-U order: `2.1` comes
after word `2` and before word `3`.

### Immediate word order

Use `next_word($a, $b)` when `$b` must be the word immediately after
`$a`. Both operands must resolve to one word. Punctuation and skipped
words count as positions. An enhanced empty node cannot be an operand
that satisfies the test. An empty node between two words leaves them
adjacent. Surface captures alone require no dependency annotation.

```pattern
adjacent_objects := v:[upos=VERB]
  where $v -[obj]-> a:[], $v -[obj]-> b:[], next_word($a, $b).
```

This pattern returns one assignment for each consecutive pair of objects.
Use `$a < $b` to allow intervening words.

### Comparing attributes of bound words

`$a.lemma = $b.lemma` and `$a.surface != $b.surface` compare scalar values. The
operands may use different token attributes. Both must designate one word
and both values must be present for either operator to succeed.

```pattern
pattern spelling_contrast := v:[upos=VERB]
  where $v -[nsubj]-> s:[], $v -[obj]-> o:[],
        $s.lemma = $o.lemma, $s.surface != $o.surface.
```

For additive label frequencies, consume the dependent and bind its governor.
The following query emits one observation per qualifying basic edge, even
when the same governor has several objects. Group its key to obtain separate
frequencies and sum them for the pooled total.

```pattern
key: [$d.dep.rel]
pattern argument_edge := d:[] where v:[upos=VERB] -[nsubj|obj]-> $d.
```

### Static validation

| Diagnostic | Rejected input |
|---|---|
| `DuplicateRelationLabel` | A repeated term after expanding sets. |
| `InvalidRelationEndpoint` | Anonymous heads, a new binder and anonymous dependent on the same edge, anonymous endpoints on enhanced edges or paths, `basic_head(…)` on a basic edge, or new binders at both ends of a basic edge. |
| `InvalidRelationModifier` | `as $edge` outside a positive enhanced edge, a boundary test outside a basic `+` path, or a regular path or repeated group that can succeed without traversing an edge. |
| `InvalidQuantifier` | A count or count binding without a dependent token test, or either on a negative relation. |
| `EnhancedGraphBindingUndefined` | A new binder in a negative relation. |
| `InvalidRelationLabel` | A malformed label, including an expanded set member. |
| `UndefinedReference` | A reference that fails to resolve to a literal set. |

`WhereContradictoryLabels` reports disjoint required labels on one
basic dependent. Use one bracket with `|` for alternatives.
`WhereContradictoryExistence` reports an exclusion that covers the
required positive labels at a shared head. For a captured negative
edge, both endpoints must coincide. Coverage accounts for subtype
wildcards.

`WhereExclusiveCaptures` reports operands that cannot coexist in a
whole clause. Distinct branches of one alternation are exclusive. A
repeated alternation can bind both captures on separate iterations.

### Ordering against publication

Apply `where` before longest-match selection and policy, as described
under [match publication](#which-matches-a-definition-publishes).
Basic dependency clauses require `dep.head` and `dep.rel` at binding
and consult only basic edges. Declare the clause on the emitting pattern.
Name each included instance whose captures the clause reads. Optional
captured edges are unsupported.
[`basic-dependencies.lx`](../patterns/dependency-structure/basic-dependencies.lx)

### Basic dependency paths

`$h -[+ LABELS]-> $d` follows one or more basic edges from ancestor to
descendant. Every edge must match LABELS. Use `+ *` for any ancestor. Label
sets, exact subtypes, subtype wildcards, and SUD deep features work as on a
direct edge.
`first LABELS` replaces the test on the edge leaving the ancestor.
`last LABELS` replaces the test on the edge entering the descendant. On a
one-edge path the boundary test alone applies.
A path takes `first` or `last`, not both. To test both edges, write two
constraints over the same endpoints, as in
`$v -[+ * first obj]-> d:[], $v -[+ * last nmod]-> $d`. A word has one
basic head, so both constraints follow the same path.

For example, to follow zero or more `xcomp` edges and then exactly one
`obj` edge, write the following pattern. It also finds a direct object of
the starting verb. A path that passes through a `ccomp` edge fails.

```pattern
embedded_or_direct := matrix:[upos=VERB]
  where $matrix -[+ xcomp last obj]-> argument:[].
```

The following search combines two paths with different boundary tests.

```pattern
pattern wo_object := w:[text=を & upos=ADP]
  where v:[upos=VERB] -[+ comp first comp:obj]-> $w,
        $w -[+ comp last comp|comp:pred]-> n:[upos in {NOUN, PROPN, PRON, NUM}].
```

A positive path may bind a named word at an endpoint. The `+` form
traverses intermediate words without testing their attributes or binding them.
Use `ling --json matches --raw-matches --witnesses` to inspect their positions.
Each qualifying endpoint assignment is considered once. At least one word
in the connected component must be bound by a one-token surface capture. `not $h -[+ *]-> $d` accepts two bound
words when the first is absent from the second's proper ancestors.
Both polarities require the dependent's chain to reach a root through usable
HEAD and DEPREL values. A missing value, out-of-range head or cycle on that
chain satisfies neither polarity. Traversal counts against the sentence's
graph-work limit.

### Regular dependency paths

Use `path(...)` in a `where` clause to follow different labels in sequence,
change direction or test intermediate nodes. Start at the left endpoint.

```pattern
verbal_object := v:[upos=VERB]
  where $v -[path(((xcomp | ccomp) [upos=VERB])* obj)]-> o:[].

subject_to_object := s:[]
  where $s -[path(^nsubj obj)]-> o:[].
```

The first pattern finds direct objects and objects reached through any
number of verbal complements. Each `xcomp` or `ccomp` step must land on
a verb. The second pattern follows `nsubj` back to the subject's head
and then follows `obj` to its object.

| Inside `path(...)` | Effect |
|---|---|
| `obj`, `obl:tmod`, `obl:*`, `family(obj)`, `@CORE` | Follow one outgoing edge matching the label, subtype condition or set. |
| `.` | Follow any one outgoing edge. |
| `^nsubj`, `^@CORE`, `^.` | Follow one matching edge from dependent to head. |
| `[upos=VERB]`, `[@nominal]` | Test the current node without moving or binding it. |
| `xcomp obj` | Take both steps in order. |
| `(xcomp \| ccomp) obj` | Take either complement step, then an object step. |
| `xcomp?`, `xcomp*`, `xcomp+` | Take the step zero or one, zero or more, or one or more times. |

A step label takes no SUD deep feature: `path(comp:aux@pass)` is an
error, and `path(comp:aux @pass)` is a `comp:aux` step followed by a step
over the set `pass`. Use `-[+ comp:aux@pass]->` to test a deep feature on
every edge of a path.

Repetition applies to the preceding step or parenthesized group.
Sequence binds more tightly than `|`. Every complete alternative must
traverse at least one edge, as must each iteration of `*` or `+`.
For example, `path(xcomp* obj)` permits a direct object. Use
`path(xcomp+)` to require at least one complement.

On the basic layer both endpoints must have valid chains to a root,
including under `not`. Use `-[enhanced path(conj* obj)]->` to follow
enhanced edges throughout the path. The same endpoint and observation
rules apply as for [enhanced paths](#enhanced-graph-constraints).
For example, `-[enhanced path(. [node.kind=empty] obj)]->` requires
an empty node between the starting node and the object.

On the enhanced layer, `path(obj ^obj)` can return to the starting node
after traversing two edges. On the basic layer, a new binder at the end of
a path is a different word from the capture at its start.
Each distinct endpoint assignment contributes one match even when several
routes connect the endpoints. To publish an intermediate node, name it
between two clauses. With `not`, supply both endpoints.

Use named endpoints or, on the enhanced layer, `basic_head(...)`.
Regular paths take no counts, `as $edge`, `first` or `last` modifiers.

### Differences from Semgrex and Odin

With two noun objects of the same verb, the number of results depends
on what you ask each system to return.

- **LX** returns the verb once for `-[obj]-> _` and twice for
  `-[obj]-> o:[upos=NOUN]`. To return the verb with a number,
  use `where count($v -[obj]-> []) as $n`. A verb with no objects gets zero.
- **[Semgrex](https://github.com/stanfordnlp/CoreNLP/blob/main/src/edu/stanford/nlp/semgraph/semgrex/SemgrexMatcher.java)**
  can enumerate both matches with `find()` or advance to a different
  matching root with `findNextMatchingNode()`.
- **[Odin §4.4](https://arxiv.org/html/1509.07513v1#S4.SS4)** binds
  arguments to existing mentions. Given one `Noun` mention per object,
  `theme:Noun = obj` produces two events for the verb trigger.
  `theme:Noun+ = obj` collects both arguments in one event.

The table compares how each search moves from its starting word.
For an LX path, use named endpoints in a `where` clause.

| From the starting word | Semgrex | Odin | LX |
|---|---|---|---|
| Follow one object edge to its dependent | `>obj` | `obj` or `>obj` | `-[obj]->` |
| Follow one object edge back to its head | `<obj` | `<obj` | `<-[obj]-` |
| Follow any one outgoing edge | `>` | `>>` | `-[*]->` |
| Reach a descendant in one or more hops | `>>` | `(>>)+` | `-[+ *]->` |

In [Semgrex patterns](https://github.com/stanfordnlp/CoreNLP/blob/main/src/edu/stanford/nlp/semgraph/semgrex/SemgrexPattern.java),
successive ungrouped relations share the first node. In LX, repeat the
same capture for siblings and use the first edge's dependent as the next
head for a chain. Semgrex `>>obj` and LX `-[+ * last obj]->` constrain
only the final edge. LX `-[+ obj]->` requires `obj` at every hop.

In Odin and inside LX `path(...)`, `obj*` means zero or more exact object
hops. Outside `path(...)`, the LX spelling `-[obj*]->` follows one edge
matching `obj` or a subtype. Prefer `-[family(obj)]->` for that search.
Use `-[path(family(obj)+)]->` for one or more such edges.

## Occurrence measurements

Place `measure` after the pattern body and any `where` clause. Each named
value belongs to the occurrence that the pattern selected. An empty selection
retains the occurrence. A graph pattern that emits several assignments
still emits one record for each assignment. Fragments cannot emit measures.

```pattern
test nominal := upos in {NOUN, PROPN, PRON}.
key: [$n]
verb := v:[upos=VERB]
  measure count($v -[*]-> [@nominal]) as $n,
          mean(($v -[*]-> [@nominal]).length) as $distance,
          tree(word).depth($v) as $depth.
```

Suppose the verb is word 1 and its only nominal dependents are words 2
and 4. The link lengths are 1 and 3, so the verb emits one record with
`$n = 2` and `$distance = 2`. With `where $v -[*]-> d:[@nominal]`
before `measure`, the pattern emits two records, one for each `$d`. Each record still
measures both links. Use an anonymous endpoint `[@nominal]` in the
`where` clause to require a nominal dependent and keep one record per verb.

| Collection | Unit and scope |
| --- | --- |
| `match.words[TEST]` | Words inside the consumed occurrence, including words crossed by `skip:`. Use `count` with the usual token tests and named tests. |
| `$v -[LABELS]-> [TEST]` | Direct word links from the captured governor anywhere in its sentence. Count the links, or select `(…).length` for their absolute lengths. |
| `tree(LAYER).links.length` | Absolute surface-position differences in the sentence tree, excluding the root attachment. Adjacent units have length one. |
| `tree(LAYER).nodes.depth` | Distances to the sentence root, including the root at zero. `tree(LAYER).depth($v)` reads the depth of the unit containing the single captured word. |
| `tree(LAYER).boundaries.open_links` | Links crossing each unit boundary, including the two sentence edges with load zero. The maximum is zero for a singleton. |

Use `tree(word)` for basic word dependencies. For stored spans, name the layer
with an identifier, dotted name, or quoted string, as in `tree(custom.layer)`.
The spans must partition the sentence in surface order and their governor links
must lead to one root in the same layer. For bunsetsu, the root span must
contain an observed root word. Other span layers require at least two spans
connected by recorded governor links. Quoting `"word"` selects a stored layer
with that name.

Punctuation and skipped tokens retain their positions. `count`, `mean`, and
`max` reduce numeric collections. `count` also accepts the collection itself.

JSON match records publish a binding of kind `measure` with its name, numeric
value, and status. An observed value has status `ok`. The count of an observed
empty selection is zero; its mean and maximum have status `empty`. A missing
layer or capture gives `unavailable`, as does a test that is undecided on a word
under the rule for [dependent counts](#counting-direct-dependents). A partially
annotated or inconsistent tree gives `invalid_tree`. These three non-`ok`
statuses carry a `null` value. If a `key:` references such a binding, the
record is unkeyed; `ling summarize` reports how many records had no key.

Use a [`where` count range](#counting-direct-dependents) to select heads by
the number of qualifying links. Use `measure count($v -[L]-> [T])` to report
the value and status of a count for each selected occurrence. Both forms
count the same links on a valid tree. When every word has a usable basic
dependency but the edges fail tree validation, the `where` count can read
those edges and the measure reports `invalid_tree`.

Measures are published in JSON match records only. When a pattern with
`interpret` entries has several readings of one occurrence, readings with the
same measures share a record and readings with different measures appear as
separate records. Any `where` dependency prerequisite still applies when the
pattern has one.

## Enhanced graph constraints

Enhanced graph constraints use `enhanced` inside the relation bracket and may
introduce graph-node binders at either endpoint:

```pattern
pattern propagated_argument := argument:[upos=NOUN]
  where predicate:[node.kind=empty]
          -[enhanced nsubj|obj|obl:* as $role]-> $argument.
```

A graph-node binder is contextual `name:[TOKEN_TEST]`; it is exactly one
graph node wide but has no surface span. At least one exact-width-one surface
capture anchors every connected enhanced component through positive edges.
For a component with no such anchor, the compiler reports
`EnhancedGraphComponentUnanchored` and names a binding in that component.
A bound node has a tagged sentence-local word or decimal empty-node identity.
Decimal empty nodes occur in the enhanced graph only. The root is unbindable.

`basic_head($dependent)` is a derived endpoint: it denotes the non-root word
selected by an exact-one-token surface capture's scalar `dep.head`. It is not a
capture or graph binding and publishes no identity. Missing, malformed, root, and
out-of-range heads produce no endpoint. Either polarity may use it; incomplete
enhanced observation proves neither presence nor absence.

`as $edge` optionally binds a name to the exact enhanced edge. Unnamed parallel edges are
existential, while named parallel edges publish distinct complete assignments.

`not ENDPOINT -[enhanced labels]-> ENDPOINT` tests an exact anti-edge. Each
endpoint must be a named surface/graph binding or a derived `basic_head(...)`,
and it holds only when no matching edge connects those exact node identities. It
introduces no node or edge binding. Enhanced edges require named or derived
endpoints even in positive queries. Clause order does not affect the result.
A matching parallel edge falsifies the constraint. Parallel edges outside
its label set are irrelevant.

`$head -[enhanced + LABELS]-> $dependent` follows one or more enhanced
edges. Every edge must match LABELS. Intermediate nodes may be words or empty
nodes. Several routes between the same endpoints contribute one assignment.
A nonempty cycle can reach its starting node. Traversal counts against the
sentence's graph-work limit. With `not`, supply bound or derived endpoints.
The constraint holds only with complete DEPS and no qualifying route. Enhanced
paths publish endpoint bindings only and accept no `first`, `last`, or
`as $edge` modifier.

Each assignment is one ordinary consuming `Match`, whose ordered `graph_bindings`
participates in equality, deduplication, and canonical order. The vector is
canonical by binding kind then name (nodes before edges), not by authored
constraint order; a `where` clause remains a conjunction.

Node keys can project `node.kind`, `node.id`, `text`, `lemma`, `upos`, or `xpos`.
A binding constrained to words by a positive basic edge or by `node.kind=word`
in every predicate branch can also project any scalar token attribute, such as
`$v.norm`; schema binding checks its value kind. A missing attribute makes the
record unkeyable. A named edge projects `$edge.rel`. Complete enhanced
observation is required for enhanced edges, so unavailable or incomplete DEPS
satisfies neither polarity.

Unsupported features include graph-only patterns, anonymous enhanced absence,
graph rewriting, and span or render projections for graph nodes.

`patterns/dependency-structure/enhanced-arguments.lx` is the introductory tracked exemplar;
`patterns/dependency-structure/enhanced-propagation.lx` exercises multi-edge propagation,
reconstruction, and exact anti-edges;
`patterns/dependency-structure/enhanced-consistency.lx` compares each non-root basic endpoint with
the complete enhanced graph and publishes compatible relative-reference and
empty-node motifs without declaring every absence an annotation error.

## Analytical interpretations

Declare `interpret $capture as role {labels}` to expose alternative
readings of a selected match. Add `classify by role` to project the
role's distinct label values onto each reading.

```pattern
interpret $possible as reading {voice: "potential"}
interpret $affected as reading {voice: "passive"}
classify by reading
rareru := (?<possible> られる) | (?<affected> られる).
```

One token produces one match with two readings. Each reading retains
the distinct joint assignment, including a role occurrence for every successful
completion of its capture on that reading. Each occurrence has a half-open
token span. Missing roles contribute no
occurrence or classification. Role labels are strings, booleans, or signed
integers. The emitting definition declares the roles, including for
captures inside references.

Ordinary match counts count the record once. Count the JSONL
`interpretations` entries to count readings. Extraction supports token
tests, captures, sequence, alternation, and repetition. A `where`
clause filters each reading using its own captures and the published
graph bindings. If extraction exceeds the sentence budget, the query fails
before publishing that sentence.

## Metadata

Metadata annotations apply to the next definition, across comments and blank
lines. Place optional `defaults` and `schema` blocks before the first
annotation or definition.

```pattern
defaults
  status: "experimental"
end

schema
  pattern layer: string required in {"S0", "S1", "S2", "S3"}
  pattern examples: list required
  fragment role: string required in {"helper"}
  status: string required in {"experimental"}
  source: string
end

layer: "S2"
examples: ["確かなようである"]
source: "corpus-study@2026"
pattern ようである := よう [lemma=だ].
```

Metadata values have types `string`, `number`, `boolean`, `list`, and `map`.
Quote strings. Use `KEY: none` to remove a file default and
`override KEY: none` to remove an inherited bundle value. Use `none` only
when the key has an inherited value. Inside a list or map, `none` is invalid.

A schema closes the descriptive key set. An empty schema allows only
compiler-owned keys. Those keys also remain available in a nonempty
schema and cannot be declared there. They are `output_name`, `groups`,
`priority_order`, `key`, `skip`, `publish`, `transform`, `tags`,
`render`, `anchor`, `within_span`, `span_dependency`,
and `max_nesting`. `examples` and `counterexamples` are declarable.
A `pattern` or `fragment` prefix scopes `required` to that kind.
Schema declarations validate annotations. They leave matching unchanged.
[Count by authored metadata](cli-usage-guide.md#counting-per-section)

### Checking exact example spans

A string in `examples` asserts at least one match. To check every occurrence,
give the sentence and its expected token intervals.

```pattern
examples: [{text: "猫と猫", spans: [[0, 1], [2, 3]]}]
cat := 猫.
```

Each pair counts tokens from zero and excludes the end. In this example the
analyzer produces three tokens, 猫, と and 猫. List each distinct interval
once, in any order. The list must contain at least one interval, and each
start must be smaller than its end. Use a string in `counterexamples` to
assert no match.

`ling check --verify-examples` checks the complete set of intervals, including
extra matches. It repeats the check under the published name when a result
policy applies. Fragment examples check only the fragment body. Captures or
graph bindings that differ at the same interval count as one span.

### Reusing annotations

A named bundle supplies descriptive metadata to the next definition that
selects it. Keep the member name and examples beside the individual pattern.

```pattern
bundle light_verb
  alternation: "light_verb"
  slot: "sahen_noun"
end

use @light_verb
member: "Nをする"
pattern lv_wo_suru := noun:[upos=NOUN] を する.
```

Declare a bundle before its first use in the same file. Bundle names have
their own namespace and must be unique in the file. Start an annotation run
with one or more `use @name` lines. For example, place `use @epistemic`
and `use @you` on successive lines to inherit a layer and a family.
Select each bundle only once. Bundles can share a key if their values are equal.
A conflict is an error at the later use, even with a local override.

File defaults apply first, followed by bundle values
and then local annotations. A local entry can repeat the same value. To change
or remove a bundle value, write `override slot: "other"` or
`override slot: none`. An override must reference a key that a selected bundle
supplies. Removal also suppresses any file default for that key. The schema
checks the effective metadata of each definition, including required keys after
removal.

Compiler-owned keys such as `key`, `skip`, and `output_name` must stay outside
bundles. A bundle applied to a fragment annotates that fragment alone.

### `key:`

`key:` takes a nonempty, ordered list of projections. A bare attribute projects
the complete match and therefore requires the definition to have statically exact
width one. A capture projection can select its sole token or explicitly select
the first, last, or joined span:

```pattern
key: [unidic.pos1, unidic.pos2]
pattern distribution := [].

key: [$head.span.norm, $collocate.norm]
pattern relation := (?<head> []+) collocate:[].
```

`$head.first.norm` reads the first token of a multi-token capture and
`$head.last.norm` its last token.

Authored field order is preserved. Projection is all-or-nothing: a missing
capture or attribute makes the record unkeyable rather than publishing a partial
tuple. A `defaults` block may supply `key:`; local `key: none` removes that
inherited key, and is an error when there is no default to remove.

A `key:` projecting the written form reads what a `substitute` wrote, and reads
it only there: `$vb.span.text` renders the substitution, `$vb.span.lemma` reports
what the tokens carry.

### `skip:`

`skip: @T` makes a pattern match as if the tokens satisfying the test `T` were
absent from the sentence:

```pattern
test dropped := text ~ /\A\W\z/.

skip: @dropped
pattern for_example := for example.
```

`for “ example` matches, and the match span includes the quote. No element of
the pattern, `[]` included, matches a skipped token, and neither a match nor a
capture starts or ends on one; spans and captures report sentence positions.
Lookarounds, `^` and `$` step over skipped tokens, so `^ well` matches
after a leading quote. A `within=` lookaround reads neighboring sentences up
to the body's maximum width before skip rewriting. Skipped tokens count toward
that limit: under `skip: @dropped`, `preceded_by(yes, within=document)`
holds after a previous sentence that ends in `yes` but not after one that ends
in `yes ”`. `any_order` already admits any tokens between its operands. A
pattern without `skip:` matches the skipped tokens like any other token.

A `defaults` block may supply `skip:`, which then applies to every pattern and
to no fragment or lexicon; `skip: none` removes it from one pattern. A `skip:`
written on a fragment or a lexicon is a compile error (`SkipUnsupported`), as
is a pattern with `skip:` that references another definition or uses
`same_as`.

### `publish:`

`publish:` lists token attributes every record must carry, without testing them.
A run publishes only the catalog's tested attributes, `text`, and what its policy
projects; list any other attribute a consumer requires here instead of writing a
predicate for it. An attribute that the corpus does not supply draws the ordinary
`warning[attribute_unavailable]`. Like `key:`, it is declared per definition and
unioned across the catalog.

### `transform:`

A `transform:` entry may carry `scope: "$capture"`, which confines that one
operation to a named capture's span:

```pattern
key: [$n.lemma, $p.lemma, $vb.span.text]
transform: [
  {op: "drop_edge", scope: "$vb", edge: "trailing", drop: "[upos in {AUX, ADP}]"},
  {op: "substitute", scope: "$vb", component: "last", attr: "lemma", table: {為る: "する"}},
  {op: "join", scope: "$vb"}
]
pattern npv := n:[upos=NOUN] p:[upos=ADP] (?<vb> []+).
```

Without a scope, a span rewrite narrows the record span and discards every
capture outside that span. The discarded captures usually include the capture
that the transform was written for. A scoped step rewrites only its own
capture: the record span, the sibling captures, and any capture nested inside
are unchanged. A scope referencing a capture that the match did not bind has no
effect. `substitute`'s `component:` selects an edge (`first` or `last`) of the
scoped span; `span` and a `$capture` component are rejected.
`patterns/lexicon/noun-particle-verb.lx` is the tracked exemplar.

A `substitute` with no later `join` is rejected unless a `key:` projects the
written form, because no output would read the substitution.

### Lexicons

Inline lexicons count authored terms however the analyzer segments them. `by` is
an authored-order union: each projection is scanned independently, and one
occurrence records every projection that recognized it.

```pattern
lexicon target_words by [text, norm] := {"大学院", "行う"}.

key: [term, segments(text)]
lexicon segmentation_counts by [text, norm] := {"大学院", "行う"}.
```

Without a key, `summarize` groups by the authored `term`, not observed surface.
`segments(text)` and `segments(norm)` preserve the actual token sequence as a
list. Prefixes, overlaps and members inside a longer member are retained;
[match selection](#which-matches-a-definition-publishes) does not apply to a
lexicon. Missing or empty `by` values break that projection's run and are
reported by `coverage --json`; changing versioned `norm` can therefore change
lexical results and catalog identity.

Inline lexicons work with `matches`, `summarize`, `explore`, and JSON evidence.
`matches --tsv` rejects them because its fixed headerless row cannot carry the
variable-length `matched_by` list; `summarize --tsv` carries terms and typed
segment lists. `resolve` and `detach` may not
select one, and lexicons may not declare `transform:` or `render:`. The policy
subject `patterns` selects ordinary patterns and excludes lexicons.

## Analyzer declarations

Use an `analyzer:` entry to declare an analyzer configuration for the catalog.
Place entries before all annotations and definitions. Each entry declares an
alternative.

```pattern
analyzer: { family: "vibrato", resource: "unidic-cwj", segmentation: ["input", "analyzer"] }
analyzer: { family: "sudachi", resource: "core", split: "C" }

pattern noun := [upos=NOUN].
```

| Field | Value |
|---|---|
| `family` | Required. The analyzer engine, such as `"vibrato"`, `"sudachi"`, `"spacy"`, or `"stanza"`. |
| `resource` | The dictionary or model, such as `"unidic-cwj"`. For Vibrato, use the dictionary name without its release suffix. |
| `split` | The Sudachi split mode: `"A"`, `"B"`, or `"C"`. |
| `segmentation` | A list of `"input"` and `"analyzer"`, naming the `--segmentation` values that the catalog admits. |

Omit an optional field to admit any value for it. Specify each field at
most once per entry. If no entry admits the loaded Vibrato dictionary, the CLI reports
`warning[dictionary_binding_mismatch]`. Matching and the exit status are
independent of this diagnostic.

## Label sets

Declare at most one `labels:` entry before annotations and definitions.
A value names a set, unions a list of named sets, or gives an explicit
`{…}` set.

```pattern
labels: {
  upos: "ud-v2",
  dep.rel: ["clearnlp", "ud-v2"],
  xpos: "penn",
  feat.VerbForm: {Fin, Ger, Inf, Part}
}

pattern passive := v:[upos=VERB] s:[] where $v -[nsubjpass | nsubj:pass]-> $s.
```

| Name | Attribute | Values |
|---|---|---|
| `ud-v2` | `upos` | the 17 UD v2 universal POS tags |
| `spacy` | `upos` | `ud-v2` and `SPACE`, which spaCy assigns to whitespace tokens |
| `ud-v2` | `dep.rel` | the 37 UD v2 universal relations; a subtype such as `nsubj:pass` is checked by its base |
| `clearnlp` | `dep.rel` | the relations of spaCy's English parsers, with the root as `ROOT` or `root` |
| `penn` | `xpos` | the Penn Treebank tags of spaCy's English taggers |

The compiler checks literal values and referenced set members, including
basic and enhanced relation labels. For subtype wildcards it checks the
base. For a qualified SUD term it checks the label before `@`.
Regex and substring tests are outside these checks. The declaration
applies per file, so an accumulated catalog may use several schemes.

After a complete scan, `ling matches` and `ling summarize` report
`warning[relation_label_unobserved]` for each relation label term in a
dependency clause or measure that matched no scanned edge, whether or not
the file declares a label set. The check is per graph, so `nsubj:xsubj`
in a basic clause is reported when the label occurs only on enhanced
edges. `family(nsubj)` and `nsubj:*` count as observed when any matching
label occurs. Terms with an `@feature` test and `*` are not checked.
Enhanced labels are not reported when no scanned sentence has an enhanced
edge. Check the label against the treebank and your search scope. For
example, `xcomp` may occur only in sentences excluded by `--where`.

CLI queries count observed values outside the sets and report
`label_outside_declared_set` without changing exit status. A well-formed
deep feature allows either the complete relation or its label to match
the set. On an indexed prepared query, the counts cover the sentences
that the run reads.

## Policy block

One optional `policy … end` block per accumulated catalog holds an ordered
program that runs on candidate matches before publication. Order is semantic: a
`resolve` before an `exclude` contests a different field than one after it.

```pattern
policy
  resolve %heads rank: [longest, start, end, pattern].
  resolve all partition: layer, rank: [longest, start, end, pattern].
  exclude @toiu with: @QUOTE, relation: within, evidence: raw.
  require @sou with: @ARU, relation: after, evidence: raw.
  detach @clause with: @TRAILING, relation: at_end, evidence: raw.
  admit all terminal: {exact: true, anchor: propositional_end}.
end
```

### Subjects

A subject is `all`, `patterns`, `@definition`, or `%group`; `patterns` selects all
ordinary emitting patterns and excludes lexicons.

`%group` membership is the union of `groups:` lists and derived `group`
declarations, so a definition may be selected by several statements. A
declaration such as `group upper_layer := layer in {"S1", "S2", "S3"}.` derives
membership from a metadata predicate over the emitting definitions: `=`/`!=`
take one quoted string, `in`/`not in` a braced set, and every form is existential
and two-valued over presence, so a definition lacking the key or carrying a
non-string value is a member of no form. `partition:`, by contrast, rejects a
non-string value.

A derived group in a literal `groups:` list is a compile error
(`LiteralEntryForDerivedGroup`); a second declaration of one name is
`DuplicateGroupDefinition`. Derivation considers emitting definitions only, so a
derived group never contains a fragment; it can contain a lexicon whose metadata
satisfies the predicate. Group names are their own `%` namespace, shared with
nothing `@` resolves.

A group has no effect until a statement references it. A declared group whose
predicate selects nothing still resolves and draws the empty-subject warning.

### Rank and partition

Policy enum values are bare, never quoted. `rank` must end `start, end, pattern`, which makes
the order total.

```pattern
resolve patterns rank: [longest, {layer: ["S3", "S2", "S1", "S0"]}, start, end, pattern].
```

A map in the rank list orders one string metadata key by the listed values,
first value winning. Every contestant must carry a listed value, and the list
must contain distinct strings.

`resolve` alone takes `partition: <key>`: the selected set is subdivided by the
string value of that metadata key on each record's definition, and the rank
contest runs independently per class. A selected definition lacking the key is
not selected by the statement; carrying it with a non-string value is a compile
error at that definition's key (`PartitionKeyNotString`), and `partition:` on any
other verb is `PartitionOnNonResolve`.

### Relations and evidence

`evidence` is `raw` or `current`, and a fragment operand forces `raw`, because a
fragment never emits.

`detach` takes `at_start` or `at_end` only, removes a region at that edge, and
cannot empty a record: the start bound is strict, so an operand covering the
whole span is not a trailing region.

Relations are evaluated on raw spans; `admit` alone reads the published end, so
its position among the statements matters.

With `relation: before, evidence: current`, a `require` can add `until: stable`.
The rule drops selected records whose adjacent predecessors are absent or
also dropped by this rule, before the next policy statement runs.

A `policy` block changes what a catalog publishes and never what it matches. A
statement whose subject selects no publishable definition draws a warning, not an
error, and has no effect.

A run reports each statement by its own source text and line under `--progress
always`, including a statement that did nothing; `matches --trace-policy N`
explains at most `N` individual records, where `not selected` is a distinct
outcome from `kept` and a dropped record's account ends at the statement that
dropped it.

### Overlaps chosen per run

A run can override the catalog's `resolve` statements for overlaps between
different definitions. `matches` and `summarize` take `--overlaps`, and
the Analysis tools page offers the same values as "Overlapping matches":

| Value | The run executes |
|---|---|
| `catalog` (default) | the block as written |
| `keep` | the block without its `resolve` statements; a later statement with `evidence: current` then receives the records that `resolve` would have dropped |
| `longest` | the block, followed by `resolve patterns rank: [longest, start, end, pattern].` when the block declares no `resolve`; a block with a `resolve` runs as written |

All three retain [match selection](#which-matches-a-definition-publishes)
within each definition.
The `run` record
carries `overlaps` when the value is not `catalog`.

### Tracked catalogs with a policy block

See [`construction-alternations.lx`](../patterns/constructions/construction-alternations.lx) for partitioned
resolution and [`sentence-final-experimental.lx`](../patterns/discourse/sentence-final-experimental.lx)
for several `admit` rules sharing one anchor.

### Anchors

An `admit` statement measures against a declared `anchor:`. The name
`sentence_end` is reserved: it resolves to the sentence's raw token count
without a declaration, and a declaration named `sentence_end` is a compile
error.
