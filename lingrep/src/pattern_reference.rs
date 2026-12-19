//! User-facing lingrep patterns language reference shared by CLI help and manual pages.

pub const PATTERN_REFERENCE: &str = r#"lingrep patterns LANGUAGE REFERENCE

A lingrep patterns file contains declarations. Definitions and policy statements end with
`.`. Metadata and `analyzer:` lines do not. Blocks close with `end`, and `#`
starts a line comment.

DECLARATIONS

  name := EXPR.                    emitting pattern
  pattern name := EXPR.            explicitly emitting pattern
  fragment name := EXPR.           reusable, non-emitting expression
  set name := {value, value}.      reusable literal set
  test name := TOKEN_TEST.         reusable token predicate
  test name(x) := TOKEN_TEST.      token predicate with a literal parameter
  fragment name(x) := EXPR.        fragment with a literal parameter
  lexicon name by [ATTR, ...] := {"term", "term"}.
  group name := META_KEY = "value".
  group name := META_KEY != "value".
  group name := META_KEY in {"value", "value"}.
  group name := META_KEY not in {"value", "value"}.

PATTERN EXPRESSIONS

  日本語                             one token whose `text` is the literal
  [TOKEN_TEST]                     one token satisfying the predicate
  []                               any one token
  @name                            a pattern or fragment reference
  @name::instance                  name one inclusion for capture references
  @name(=value)                    include a parameterized fragment
  @name(=value)::instance          name a parameterized fragment inclusion
  EXPR EXPR                        sequence
  EXPR | EXPR                     alternation
  EXPR & EXPR                     intersection on the same span
  any_order((?<a> EXPR), ...)     distinct named one-token nodes in any order
  (EXPR)                           grouping
  EXPR?  EXPR*  EXPR+             optional and unbounded repetition
  EXPR{N}  EXPR{N,}  EXPR{N,M}    bounded repetition
  ^  $                             sentence start and sentence end
  name:[TEST]                     name one token or graph node
  (?<name> EXPR)                  capture the full expression span
  $name / $instance::name        local capture / direct capture of a named inclusion
  same_as($name)                  repeat the captured token span by `text`
  same_as($name, by=ATTR)         repeat it by another attribute
  preceded_by(EXPR)               require a match ending here
  !preceded_by(EXPR)              require no match ending here
  followed_by(EXPR)               require a match starting here
  !followed_by(EXPR)              require no match starting here
  followed_by(EXPR, within=document)
                                  let EXPR continue into the next sentences
  followed_by(EXPR, within=KIND)  let EXPR continue within one KIND division

The spellings not_preceded_by(EXPR) and not_followed_by(EXPR) also work.
Quantifiers bind before sequence, sequence before intersection, and
intersection before alternation. Lookarounds are zero-width and read only the
current sentence unless written with `within=document` or `within=KIND`; a
scoped body must have a maximum width and contain no lookaround. It may match
neighboring sentences of the same document or innermost division of that
kind; excluded sentences end the window.
`any_order` admits implicit `[]*` gaps, publishes one longest result per
surface permutation, and requires two or more exact-width-one captures.

LITERAL PARAMETERS

`test aux(ending) := lemma=${ending}.` declares a literal parameter.
`[@aux(=仕舞う)]` supplies the literal before attribute normalization.
Use `${name}` with `=`, `!=`, `~`, or `!~` within the declaring body.

MATCH-LOCAL VALUE VARIABLES

`[lemma=${?form}]` binds a scalar on the first successful test along a match path.
Each name binds independently in the emitting definition. Later tests compare
with its bound value. Use one positive variable equality per bracket.

DEPENDENCY CONSTRAINTS

Use within_span: "bunsetsu" to confine the match to a sentence span.
The map form accepts kind, label, capture and position (inside, whole or head).
span_dependency: {kind: "bunsetsu", dependent: "d", governor: "g"} requires
a directed edge between spans containing the named captures.
span_dependency: "bunsetsu: $v.head@VP -> $n.head@NP" follows a governor-to-dependent
edge between two bunsetsu heads. Add arrows to follow a chain; use a list of
paths to require all of them. A bare capture tests containment; .whole tests
the full span.

Use where span(bunsetsu, $v.head@VP -> $n.head@NP) to select spans by their
heads and labels. A dotted layer or quoted label is accepted. Combine span
paths and token relations with commas. Span-only queries read the span layer.
Use -["P"]-> for a typed KNP link and $n.head[feature="並列"] to test span
properties. Available properties include memo, dependency_type, head_source,
case_frame and unfilled_case. Test one value with feature="hidden",
memo ~ "draft", memo ~ /^draft/, head_source in {declared, derived} or
feature in @ROLE. Join tests with & on the same span. Use !=, !~ or
not in when no value may match. The span must exist, but the property
may be absent for a negative test.
Use span(phrase, $a.head <- @S -> $b.head) for two distinct children of
the same S span. The pattern body determines their word order.

Use where alternate($w, [lemma="北" & juman.posid=6]) to test one alternate
reading of a single-token capture. The original token matches once.

Use where relation(pas, $p.head -["ヲ"]-> _) to require an imported PAS edge.
Use where not relation(pas, $p.head -["ガ"]-> _) to require an annotated
anchor with no matching link in scope. Negated links cannot bind names.
Use the capture on either side of the arrow. The other endpoint can bind a
document span or referent with peer:[]. A token test such as
peer:[lemma=本] checks the head word of a span endpoint in any admitted
sentence of the document. Add as $edge after the label to bind the edge.
Layers are pas, bridging, coreference and discourse.
Use & argument_type=O after a PAS label to require an omitted argument,
and & referent=著者 to require an external referent.
Use where same_entity($m.head, peer:[]) to bind another mention that
shares a resolved entity; peer:[...] tests its head word. Add
membership=nonidentical to select pairs with a nonidentical membership
in the shared entity.

For a direct basic dependency, place the word to return on the left.
The arrow points from head to dependent in either word order.

  has_object := [upos=VERB] -[obj]-> _.
  object := [upos=NOUN] <-[obj]- [upos=VERB].
  pairs := [upos=VERB] -[obj]-> o:[upos=NOUN].

The first returns each qualifying verb once, the second each noun object,
and the third one match per verb and noun object pair. Name the left word
with `verb:[upos=VERB] -[family(obj)]-> _` to use `$verb` in the key.
Otherwise it binds `$focus`. An incoming arrow binds `$head` unless named.
Use `where` with explicit captures for more constraints or enhanced edges.

An emitting pattern may close with a `where` clause of comma-separated edge
constraints over its named captures:

  pattern sov := s:[dep.rel=nsubj] []* o:[dep.rel=obj] []*
                 v:[upos=VERB]
    where $v -[nsubj]-> $s, $v -[obj]-> $o.

`$head -[label]-> $dependent` holds when the dependent token's `dep.rel`
matches the bracket and its `dep.head` designates the head token. Both
operands must be captures of statically exactly one token, except for the
binder form below; a fragment may not
declare a clause, and an operand may not relate a capture to itself. The
clause filters candidate matches before publication filtering, so a shorter
passing match survives a longer failing one. Binding a relation-bearing catalog
requires a corpus that carries `dep.head` and `dep.rel` (CoNLL-U or a
dependency-parsing analyzer); binding fails if these attributes are absent. This form
matches basic edges only; `dep.enhanced` is not consulted.

`not $head -[labels]-> $dependent` holds when both captures bind and no matching
edge connects their final token assignments.

Either endpoint of a positive basic edge may instead be a graph-node binder,
which binds one word anywhere in the sentence:

  key: [$h.lemma, $d.dep.rel, $d.lemma]
  pattern edge := d:[] where h:[] -[*]-> $d.

Each binding is a separate match, so `edge` matches every basic edge once,
whatever the distance or order. A root attachment or an unusable `dep.head`
contributes no edge. The other endpoint must reference a one-token surface
capture or another graph-node binder. A key can read any scalar token attribute
from a binder proven to select only words, including `norm`. A positive basic
edge or `node.kind=word` in every predicate branch proves this. Other binders
can project only `text`, `lemma`, `upos`, `xpos`,
`node.id` and `node.kind`.
A later edge may name the binder as `$name`, so one clause can bind every word
of a connected subtree; the binders of basic edges bind distinct words.

`next_word($a, $b)` requires two consecutive words in that order. Punctuation
and skipped words count. Empty nodes neither qualify nor interrupt adjacency.
`$a < $b < $c` requires each named node to precede the next in sentence order.
Operands are one-token captures or graph-node binders of the clause. When two
binders have the same test, relation and head, a pattern matches each pair of
words twice, once for each assignment; `$a < $b` keeps one:

  pattern two_objects := v:[upos=VERB]
    where $v -[obj]-> a:[upos=NOUN], $v -[obj]-> b:[upos=NOUN], $a < $b.

A range after a dependent test counts qualifying words once each:
  where $v -[*]-> [upos=NOUN]{2}    exactly two noun dependents
  where $v -[obj]-> []{1,3}         one through three direct objects
Use {N,} for an open upper bound. Missing edge or tested attribute data
makes a count unknown. A range filters the head once.
Use `where count($v -[*]-> [upos=NOUN]) as $n` to keep every head with its
count, including zero. A range goes inside the call, after the token test.
The alternate spelling `where $v -[*]-> [upos=NOUN] as $n` also binds a count.
Use `where $v -[*]-> n:[upos=NOUN]` to bind each noun instead.
Use `key: [$n]` for a frequency table. Unknown counts leave the key unfilled.

Bind occurrence measurements after the body and any where clause:
  profile := ^ []+ $ measure mean(tree(word).links.length) as $distance.
  verb := v:[upos=VERB] measure count($v -[*]-> [upos=NOUN]) as $n.
Use tree(word) for basic dependencies or name a governed span layer,
for example tree(bunsetsu) or tree(custom.layer). Span layers must partition
the sentence and have one connected root. Bunsetsu requires a word root in
the root span. Other span layers require recorded governor links.
Reduce links.length, nodes.depth, or boundaries.open_links with count, mean,
or max. Read tree(word).depth($v)
for one captured word, or count(match.words[TEST]) for a matched span.
A measure keeps the occurrence and can supply a key with key: [$n].
After an expression, measure starts this clause; match the word with
[text=measure].

Compare scalar attributes on captured words or graph-bound words:
  where $a.lemma = $b.lemma, $a.surface != $b.surface
Both operands must supply a value. A where clause on an interpreted pattern
filters each reading against the published graph assignment.

Use `_` when only existence matters, not the dependent's identity:

  where $v -[family(obj)]-> _       some direct object exists
  where not $v -[family(obj)]-> _   no direct object exists
  where $v -[obj]-> [upos=PRON]   some direct object satisfies the token test
  where not $v -[obj]-> [upos=PRON]
                                      no direct object satisfies the complete test

Each graph assignment survives at most once, even with several matching
dependents. Neither `_` nor a target predicate adds a capture or result field.
A graph-bound word can head a basic test or count, in either clause order.

  where $v -[obj]-> n:[], $n -[case]-> [text=を]
  where $v -[obj]-> n:[], count($n -[case]-> []) as $k

The first keeps each object marked with を. The second counts case dependents
per object. An enhanced empty node cannot head either test or its negation.

A captured negative constraint and either anonymous polarity require every token
in the supplied sentence to carry usable scalar `dep.head` and `dep.rel` values
with an in-range head. Incomplete dependency evidence fails these constraints.

A bracketed dependent is likewise anonymous and constrained by the ordinary
one-token Boolean test. Named tests and sets are legal there. A missing value
does not witness the positive form. For `not`, every edge-compatible dependent
must supply every referenced predicate attribute; a missing required value
fails the constraint rather than proving absence.

The bracket holds one or more terms joined by `|`:

  -[*]->                          any present basic relation
  -[nsubj]->                      exactly nsubj, excluding subtypes
  -[family(obl)]->                obl and all its subtypes (also written obl*)
  -[enhanced obl:před:ins]->      an exact multi-part enhanced label
  -[obl:tmod]->                   an exact subtyped label
  -[obl:*]->                      any subtype of `obl`, but not bare `obl`
  -[nsubj|csubj]->                either label
  -[@SUBJ|expl]->                 a named `set`'s members, plus a literal
  -[comp:aux@pass]->              a label with the SUD deep feature `pass`
  -[*@!pass]->                    any observed relation without that feature

`-[*]->` matches any scalar `dep.rel` value present on the dependent token;
it does not match a missing attribute and cannot be combined with other terms.
`obl` and `obl:tmod` are different labels, so `-[obl:*]->` excludes the
unsubtyped form. Write `-[family(obl)]->` for either. A `@name`
term names a `set` declaration and resolves where `[x in @S]` resolves; a
member that is not a well-formed relation label is a compile error. A term
repeated in one bracket, and two positive constraints sharing a dependent capture with
disjoint label sets, are both rejected: a token carries exactly one `dep.rel`,
so the first adds nothing and the second could never match.

Deep-feature terms apply to basic and enhanced edges. `@!pass` also accepts
a label with a different feature. `comp:*@pass` accepts any `comp` subtype.
Names begin with an ASCII lowercase letter and may continue with lowercase
letters, digits and underscores. A term with a deep-feature test can appear
as an unquoted `set` member (for example `set S := {comp:aux@pass}.`). Plain
exact labels still compare the full relation. The key projections
`deep($dependent.dep.rel)` and `deep($edge.rel)` read only the feature of a
basic relation and a named enhanced edge, respectively. A missing feature
makes the occurrence unkeyable.

Two operands that no single match can bind together are rejected as well: a
capture in an alternation branch binds only when that branch is taken, so
`((?<a> …) | (?<b> …)) where $a -[obj]-> $b` could never match. A repetition
is the exception, and it is legal — `((?<a> …) | (?<b> …))+` enters the
alternation once per iteration, so two iterations bind both.

Reporting which member matched requires no new syntax: the dependent
capture carries its own `dep.rel`, published via `key: [$d.dep.rel]`.

A multi-label bracket is one disjunction, not an independent count per label.
Its admitted candidates compete in the definition's per-start longest-match
selection, so keyed counts can depend on the bracket's sibling labels. Use one
definition per label when every row must be that label's own pattern count.
`matches --raw-matches` bypasses policy, but not this matcher selection;
`summarize` has no raw mode.

Use a leading + to follow basic edges from ancestor to descendant.

  $v -[+ *]-> $n                    any proper ancestor
  $v -[+ comp first comp:obj]-> $w  comp:obj followed by zero or more comp
  $w -[+ comp last comp:pred]-> $n  zero or more comp followed by comp:pred

A positive path can bind an endpoint with name:[TEST]. A negative path
requires two bound words. A basic + path requires a complete, acyclic
chain from the dependent to a root for either polarity.

Use path(...) in a where clause to combine steps and test intermediate nodes.

  $v -[path(xcomp* obj)]-> o:[]          direct or embedded object
  $s -[path(^nsubj obj)]-> o:[]         subject to head to object
  $v -[path(((xcomp | ccomp) [upos=VERB])* obj)]-> o:[]
                                        test each complement for VERB
  $v -[enhanced path(conj* obj)]-> o:[] enhanced edges throughout

Read left to right. Each label, family(obj), @SET or . (any label) follows
one edge to a dependent. Prefix a step with ^ to reach a head. [TEST] checks
the current node without moving. Use spaces for sequence, | for alternatives
and parentheses to group steps. Suffix ? means optional, * zero or more and
+ one or more. Inside path(...), obj* repeats exact object steps. Outside,
-[obj*]-> matches one edge in family(obj).

Every complete alternative and every iteration of * or + must cross an edge.
A route can return to its start. Multiple routes to the same endpoints yield
one assignment. Both basic endpoints must have valid chains to a root.
Use named endpoints or, on the enhanced layer, basic_head(...). Omit counts,
first, last and as $edge.

Enhanced dependency graph constraints put `enhanced` first inside the label
bracket. Either endpoint may reuse an exact-width-one surface capture or
introduce one named graph node with an ordinary one-token predicate:

  pattern elided_argument := argument:[upos in {NOUN, PROPN, PRON}]
    where predicate:[node.kind=empty]
            -[enhanced nsubj|obj|obl:* as $role]-> $argument.

The body must consume at least one surface token, and every connected enhanced
component must reach one of its captures. A graph node is identified by its
sentence-local CoNLL-U ID and is not assigned a surface span; `node.kind` is
`word` or `empty`, and `node.id` preserves the integer or decimal spelling.
Introduced nodes may use `node.kind`, `node.id`, `text`, `lemma`, `upos`, and
`xpos` in their predicates. Another constraint may reuse the introduced name.

`basic_head($dependent)` instead derives the non-root word selected by an
exact-width-one surface capture's scalar `dep.head`:

  pattern absent := dependent:[dep.head!=0]
    where not basic_head($dependent) -[enhanced *]-> $dependent.

It is not a capture or graph binding and publishes no node identity. A missing,
malformed, root, or out-of-range head produces no endpoint. It may appear on
either side of a positive or negative enhanced relation.

An exact negative enhanced edge uses bound or derived endpoints:

  not $head -[enhanced obj|obl:*]-> $dependent

It holds when no matching edge connects those node identities. It introduces
no graph binding; `as $edge`, endpoint binders, `_`, and predicate targets are
positive-only. Positive graph assignments are completed before negative edges
are checked, so constraint order is not semantic. A matching parallel edge
falsifies the constraint; other parallel labels are irrelevant.

Use $head -[enhanced + LABELS]-> $dependent for a chain of one or more
matching edges. Only the endpoints contribute bindings. Parallel edges and
multiple routes yield one assignment per endpoint pair. A nonempty cycle may
reach its starting node. Negation tests for absence between bound or derived
endpoints. Paths take no first, last, or as $edge modifiers.

`as $edge` optionally names the exact enhanced edge. This matters when the
same endpoints carry parallel labels: an unnamed edge is existential, while a
named edge publishes one assignment per matching edge. A `key:` may project
`$node.node.kind`, `$node.node.id`, the graph-node lexical attributes above,
and `$edge.rel`. Published graph bindings use canonical node-name then
edge-name order, independent of constraint order. Complete enhanced observation
is mandatory; unavailable or
incomplete DEPS satisfies neither positive nor negative enhanced constraints.
Optional graph bindings and generalized anonymous enhanced absence are
unsupported.

TOKEN TESTS

  ATTR = value                    exact literal equality
  ATTR != value                   exact literal inequality
  ATTR in {value, ...}            membership in an inline set
  ATTR in @set                    membership in a named set
  ATTR not in SET                 non-membership
  ATTR near value >= 0.6          value's word vector is at least this similar
  ATTR not near value >= 0.6      present value that is less similar, or has
                                  no vector
  ATTR ~ value                    literal substring search
  ATTR ~ /regex/                  regular-expression substring search
  ATTR !~ value                   negated substring search
  ATTR !~ /regex/                 negated regular-expression search
  ATTR has value                 set-valued attribute contains a value
  ATTR has any SET               contains any member of a set
  ATTR not has value             does not contain a value
  ATTR not has any SET           contains no member of a set
  @test                           a named token test
  !(TOKEN_TEST)  !@test           true Boolean complement
  TEST & TEST                    conjunction
  TEST | TEST                    disjunction

Separate word operators with whitespace. In `[miscset.tag has any]`,
`any` is a literal. In `[miscset.tag has any {a, b}]` it introduces a set.
A leading slash after `~` or `!~` opens a regex. Close it on the same
line. Write `\u002F` for a literal leading slash in an unquoted search.

`has`, `has any`, `not has`, and `not has any` require a set-valued attribute;
`=`, `!=`, `in`, and `not in` require a scalar one. `~` and `!~` read either:
over a set they are existential over its entries, so `[conllu.misc ~ Inf=]`
holds when some entry starts that way.

`near` requires a word-vector file or bundle (`--vectors PATH` or LINGREP_VECTORS_PATH) and
compiles to the set of the file's values whose cosine similarity to `value` is
at least the number, which lies between 0 and 1. White space must separate the
value from `>=`. A value with no vector in the file is an error.

Inside `[...]`, `!` binds before `&`, and `&` before `|`. A missing attribute
satisfies neither `=` nor `!=`, and neither `~` nor `!~`. Boolean `!` is a true
complement, so it does match a token that lacks the complemented attribute.
Here, SET means either `{value, ...}` or a named set such as `@name`.

ATTRIBUTES AND VALUES

Portable attributes are `text`, `surface`, `lemma`, `norm`, `upos`, and
`xpos`. UD features use `feat.Name` or `feat.Name[layer]`; analyzer-specific
attributes use two or more lowercase dotted segments, each starting with a
letter, such as `unidic.pos1`, and the first segment cannot be a portable
name or `feat`. A key contains no white space. Run `ling coverage` to see which
attributes are present in a corpus.

`surface` is the exact source text of a token and `text` is its match key: the surface without variation selectors, with half-width katakana
widened, U+FF5E as U+301C, canonical composition (NFC), and full-width ASCII
as ASCII. Over the source 葛 U+E0100 城, `[text=葛城]` matches and
`[surface=葛城]` does not.

`text` literals and set and lexicon members compared with `text` are folded
the same way, so `[text=ＮＨＫ]` finds NHK; `check` reports each as
`FoldedLiteral`. A corpus prepared before 0.9 has no `surface` and carries
`text` unfolded, and `matches` reports `warning[text_unfolded]` for it. `surface` literals are compared exactly,
without the fold or NFC; `lemma`, `norm` and other attributes as written. A regex on `text` is used as written; one containing a character
the fold changes is reported as `RegexNotFolded`, because the folded `text`
never contains that character.

Token-test values are unquoted. Use `/.../` for a regular expression and
`\uXXXX` for punctuation or whitespace that cannot appear bare. `=`, `!=`,
`in`, and `not in` accept literals only; regex operands require `~` or `!~`.
A bare value ends at whitespace or `&`, but not at `|`: `[text=a|text=b]` is
rejected as `PipeInBareValue`. Write `[text=a | text=b]` for disjunction, or
`[text=a\u007Cb]` when the literal value contains a pipe.
Metadata quotes its values and a token test never does, so `[text=\u0022x\u0022]`
would specify the literal `\u0022x\u0022`; it is rejected as
`QuotedAttributeValue`. The same error rejects values in typographic or
Japanese quotes, such as `”x”`, `「x」`, and `『x』`. A syntax error at a
full-width `［`, `＝`, or ideographic space names the ASCII character to
type instead.

METADATA

Metadata lines immediately before a definition annotate that definition:

  layer: "S2"                     string (strings are always quoted)
  examples: ["one", "two"]       list
  enabled: true                   boolean
  weight: 1.5                     number
  options: {mode: "strict"}       map

`none` is valid only on a top-level annotation to remove an inherited
value. There is no `null` value.

  defaults
    status: "experimental"
    key: [lemma]
  end

  schema
    pattern layer: string required in {"S0", "S1", "S2"}
    fragment role: string
    examples: list
  end

With --verify-examples, a string requires a match anywhere. To require
exactly the listed token spans (zero-based, exclusive end), write:

  examples: [{text: "猫と猫", spans: [[0, 1], [2, 3]]}]

One `defaults` block and one `schema` block may appear before the first
definition. Schema types are `string`, `number`, `boolean`, `list`, and `map`.

  bundle light_verb
    alternation: "light_verb"
    slot: "sahen_noun"
  end

Start a definition's annotations with `use @light_verb` to apply its
descriptive metadata. Declare bundles earlier in the same file. Put each
`use @name` on its own line before local annotations. Bundles must assign
the same value to any shared key. Use
`override slot: "other"` or `override slot: none` for a local exception.

ANALYTICAL INTERPRETATIONS

  interpret $possible as reading {voice: "potential"}
  interpret $affected as reading {voice: "passive"}
  classify by reading
  rareru := (?<possible> られる) | (?<affected> られる).

Each distinct assignment of role spans and typed labels is one interpretation
of the emitted match. Repeated roles retain every occurrence. The optional
`classify by` collects the selected role's distinct label values per reading.
`matches --json` includes these readings; `summarize` counts the match once.
Use token tests, captures, sequence, alternation and repetition in the pattern.

ANALYZER REQUIREMENTS AND RESULT KEYS

  analyzer: {family: "vibrato", segmentation: ["input"]}
  analyzer: {family: "sudachi", resource: "core", split: "C",
             segmentation: ["input", "analyzer"]}

Repeat `analyzer:` to declare alternatives.

  vectors: {resource: "name", blake3: "64 hex digits"}

declares the word-vector file for which a catalog's `near` thresholds were chosen, by
the BLAKE3 digest of the file; `resource` is a label. Reading a file with
another digest is reported as a warning. A result key is an ordered list:

  key: [lemma, $head.norm, $span.first.text, $span.last.lemma,
        $span.span.norm]

Lexicons may also project `term` and `segments(ATTR)`. `key: none` removes a
default key.

`skip: @T` makes a pattern match as if the tokens satisfying test `T` were
absent: they may lie between its elements, no element matches one, and a match
or capture neither starts nor ends on one. Lookarounds, `^` and `$` step over
them; a `within=` lookaround reads neighboring tokens up to its maximum body
width before skip rewriting, including skipped tokens in that limit. A
`defaults` block may supply it for every pattern, and `skip: none` removes it
from one. A pattern with `skip:` may not reference another definition or use
`same_as`.

LABEL SETS

  labels: {upos: "ud-v2", dep.rel: ["clearnlp", "ud-v2"], xpos: "penn",
           feat.VerbForm: {Fin, Ger, Inf, Part}}

One `labels:` entry may appear before any annotation or definition. It maps
each attribute to the label set that the file's literals belong to: a named set, a
union of named sets, or an explicit `{…}` list. A literal outside its set is a
compile error. A `matches` or `summarize` run warns with token counts when the
corpus has values outside a declared set. Named sets: `ud-v2` (upos; dep.rel, where `nsubj:pass` is
checked by `nsubj`), `spacy` (upos: ud-v2 and SPACE), `clearnlp` (dep.rel), and
`penn` (xpos).
For `comp:aux@pass`, `dep.rel` declarations check `comp:aux`. A feature term
with `*` supplies no label literal to validate. An observed decorated value
passes if its full spelling or its label belongs to the declared set.

COMPILER-OWNED METADATA

These annotations control publication and require no `schema` declaration:

  output_name: "published name"
  groups: ["group-name", "other-group"]
  priority_order: 2
  publish: ["conllu.misc"]
  tags: {source: "corpus", voice: {passive: "passive"},
         head_lemma: {$head: "lemma"}}
  transform: [{op: "drop_edge", scope: "$vb", edge: "trailing",
               drop: "[upos=AUX]", keep: "[lemma=だ]"},
              {op: "truncate_before", stop: "[upos=SCONJ]"},
              {op: "substitute", component: "last", attr: "lemma",
               table: {為る: "する"}},
              {op: "join"}]
  anchor: {name: "propositional_end", exclude: "trailing_fragment"}
  max_nesting: {depth: 0, witness: ["sentence|。"],
                divergence: ["sentence|（note）。"]}

`publish:` carries an attribute into published records without constraining
on it. A `transform:` entry may carry `scope: "$capture"`, confining that
operation to one capture's span; without it a span rewrite narrows the record
and drops the captures that fall outside. A `key:` projecting the written form
reads what a `substitute` wrote.

`anchor:` may also be a list of anchor maps. `max_nesting:` belongs on the
fragment named by an anchor's `exclude`. `render:` is reserved, but this
release has no registered renderer names; use `transform:` to build a unit.
Compiler-owned keys must not be declared in a `schema` block.

POLICY PROGRAMS

  policy
    resolve SUBJECT partition: META_KEY,
      rank: [longest, start, end, pattern].
    exclude SUBJECT with: OPERAND, relation: within, evidence: raw.
    require SUBJECT with: OPERAND, relation: in_sentence, evidence: current.
    detach SUBJECT with: OPERAND, relation: at_end, evidence: raw.
    admit SUBJECT terminal: {within: 5, anchor: sentence_end}.
  end

A SUBJECT is `all`, `patterns`, `@definition`, or `%group`. An OPERAND is
`@definition` or `%group`. Relations are `at_start`, `at_end`, `after`,
`before`, `within`, and `in_sentence`; evidence is `raw` or `current`.
With `relation: before, evidence: current`, add `until: stable` to `require`
to drop records whose adjacent predecessors also fail that requirement.
Rank criteria include `longest`, `shortest`, `priority_order` and a metadata
order such as `{layer: ["S3", "S2", "S1", "S0"]}`, highest preference first.
Every contestant must carry a listed string value. End each list with
`start, end, pattern`. `partition:` is optional.
`admit` accepts `terminal: {exact: true, anchor: NAME}` or
`terminal: {within: N, anchor: NAME}`. Policy statements run in source order.

Run `ling check --patterns FILE` to validate a complete catalog, or
`ling check --pattern 'EXPR'` to validate one inline expression."#;
