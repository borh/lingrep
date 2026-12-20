module
prelude
public import Trusted.MirSemantics

@[expose] public section

namespace Spec

open Trusted.MirAst Trusted.MirSemantics

def u32 (value : Nat) : Val := .scalar ⟨.i32, false, BitVec.ofNat 128 value⟩

def u64 (value : Nat) : Val := .scalar ⟨.i64, false, BitVec.ofNat 128 value⟩

/-- The function named `identity` terminates on `args`, and `out` is its only
outcome. -/
def Returns (program : Program) (identity : String) (args : List Val)
    (out : Val) : Prop :=
  ∃ (defId : DefId) (body : Body),
    Trusted.MirSemantics.getElem? program.bodies defId = some body ∧
    body.identity = identity ∧
    Behavior (entryProgForBody program defId) { args := args }
      (.returned ⟨out, ⟨[]⟩⟩) ∧
    ¬ Diverges (entryProgForBody program defId) { args := args } ∧
    SatisfiesPost (entryProgForBody program defId) { args := args }
      (fun outcome => outcome = .returned ⟨out, ⟨[]⟩⟩)

/-- Every `u64` count has two `u32` words that `descending_count` maps back to
it, and the words are the base-2^32 digits of `u64::MAX - count`, so comparing
`(high, low)` pairs orders counts from largest to smallest. -/
def specs : Specs :=
  { safety := fun _ _ => True
    property := fun program =>
      ∀ count : Nat, count < 18446744073709551616 →
        ∃ high low : Nat,
          high < 4294967296 ∧ low < 4294967296 ∧
          high * 4294967296 + low + count = 18446744073709551615 ∧
          Returns program "rust-path-v1::descending_high" [u64 count] (u32 high) ∧
          Returns program "rust-path-v1::descending_low" [u64 count] (u32 low) ∧
          Returns program "rust-path-v1::descending_count" [u32 high, u32 low]
            (u64 count) }

end Spec

end
