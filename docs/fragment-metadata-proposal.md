---
title: Fragment metadata and match evidence
type: investigation
status: historical
summary: Keep authored metadata local to definitions. Consider explicit selected-occurrence evidence only for a concrete analysis that existing captures cannot express.
updated: 2026-11-16
refs:
  - vibrato-pipe-ovcn
  - pattern-language-reference.md
---

# Fragment metadata and match evidence

The proposal recommended keeping authored metadata on its owning definition.
Use metadata on emitting patterns for definition-level categories. Use shared
defaults or bundles to avoid repeating those annotations. See
[metadata](pattern-language-reference.md#metadata) and
[analytical interpretations](pattern-language-reference.md#analytical-interpretations)
for the shipped forms.

A reference can occur in an optional branch, repetition, or assertion. Two
successful derivations can produce one published span while using different
fragments. The reference graph therefore gives dependencies at compile time.
An analysis of individual matches needs evidence from a successful derivation.

The proposal considered these independent extensions.

| Need | Candidate | Condition |
|---|---|---|
| Repeated definition categories | Explicit static derivation for a named key | The author defines agreement, overrides, and unsets. Defaults cannot express the needed category. |
| A role on one published match | Opt-in evidence for a selected fragment occurrence | A named analysis has an ambiguous or repeated example that existing captures cannot express. |
| Every successful derivation | A separate ambiguity analysis | The caller requires all witnesses and can specify separate output, identity, and resource limits. |

For selected-occurrence evidence, define which witness wins, how assertions
and transformations affect it, and which occurrences fit within the output
budget. Keep the witness separate from definition metadata and from match
identity. Test the distinction with a reference whose use differs across
derivations of the same span, then measure extraction and publication costs
on the affected catalog.
