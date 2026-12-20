module
prelude
public import Trusted.MirSemantics

@[expose] public section

namespace Spec

open Trusted.MirAst Trusted.MirSemantics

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

/-- For all `u64` arguments, `range_fits` returns whether the sum of `offset`
and `len` as natural numbers is at most `available`. The sum is not reduced
modulo 2^64, so a range whose end exceeds `u64::MAX` does not fit. -/
def specs : Specs :=
  { safety := fun _ _ => True
    property := fun program =>
      ∀ available offset len : Nat,
        available < 18446744073709551616 →
        offset < 18446744073709551616 →
        len < 18446744073709551616 →
        Returns program "rust-path-v1::range_fits"
          [u64 available, u64 offset, u64 len]
          (.bool (decide (offset + len ≤ available))) }

end Spec

end
