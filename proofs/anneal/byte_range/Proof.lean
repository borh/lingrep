module
prelude
public import Expected
import Anneal.MirWp.Execution
import Anneal.MirWp.Scalars
import Anneal.AiPcc.MirPcc
import Anneal.MirSymExec
import Init.Omega
import Init.Data.Int.Order

namespace Proof

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Anneal.AiPcc
open Anneal.MirTotal

private theorem toNat_ofNat {n : Nat} (h : n < 340282366920938463463374607431768211456) :
    (BitVec.ofNat 128 n).toNat = n :=
  Nat.mod_eq_of_lt h

private theorem lt_u128 {n : Nat} (h : n < 340282366920938463463374607431768211456) :
    (BitVec.ofNat 128 n).toNat < intWidthModulus .i128 := by
  rw [toNat_ofNat h]
  exact h

private theorem widen_lt {n : Nat} (h : n < 18446744073709551616) :
    n < 340282366920938463463374607431768211456 :=
  Nat.lt_trans h (by decide)

private theorem var64 (n : Nat) (h : n < 18446744073709551616) :
    truncateBitsComp .i64 (BitVec.ofNat 128 n) = BitVec.ofNat 128 n := by
  rw [truncateBitsComp_eq]
  exact truncateBits_of_toNat_lt (by rw [toNat_ofNat (widen_lt h)]; exact h)

private theorem widen (n : Nat) (h : n < 18446744073709551616) :
    evalIntToIntCast (.scalar ⟨.i64, false, BitVec.ofNat 128 n⟩) (.int .i128 false) =
      .ok (.scalar ⟨.i128, false, BitVec.ofNat 128 n⟩) := by
  have hSrc : Nat.mod n (intWidthModulus .i64) = n := Nat.mod_eq_of_lt h
  have hDst : Nat.mod n (intWidthModulus .i128) = n := Nat.mod_eq_of_lt (widen_lt h)
  rw [evalIntToIntCast_unsigned, toNat_ofNat (widen_lt h), hSrc, hDst]

private theorem sum_lt (a b : Nat) (ha : a < 18446744073709551616)
    (hb : b < 18446744073709551616) :
    a + b < 340282366920938463463374607431768211456 := by
  omega

private theorem add_u128 (a b : Nat) (ha : a < 18446744073709551616)
    (hb : b < 18446744073709551616) :
    evalBinOp .add (.scalar ⟨.i128, false, BitVec.ofNat 128 a⟩)
        (.scalar ⟨.i128, false, BitVec.ofNat 128 b⟩) =
      .ok (.scalar ⟨.i128, false, BitVec.ofNat 128 (a + b)⟩) := by
  have hMod : Nat.mod (a + b) (intWidthModulus .i128) = a + b :=
    Nat.mod_eq_of_lt (sum_lt a b ha hb)
  rw [evalBinOp_add_unsigned_eq .i128 (lt_u128 (widen_lt ha)) (lt_u128 (widen_lt hb)),
    toNat_ofNat (widen_lt ha), toNat_ofNat (widen_lt hb), hMod]

private theorem int_le (a b : Nat) : Int.ofNat a ≤ Int.ofNat b ↔ a ≤ b :=
  Int.ofNat_le

private theorem le_u128 (a b : Nat) (ha : a < 340282366920938463463374607431768211456)
    (hb : b < 340282366920938463463374607431768211456) :
    evalBinOp .le (.scalar ⟨.i128, false, BitVec.ofNat 128 a⟩)
        (.scalar ⟨.i128, false, BitVec.ofNat 128 b⟩) =
      .ok (.bool (decide (a ≤ b))) := by
  rw [(evalBinOp_cmp_eq .i128 false _ _).2.2.2.1,
    decodeScalar_unsigned_of_lt (lt_u128 ha), decodeScalar_unsigned_of_lt (lt_u128 hb),
    toNat_ofNat ha, toNat_ofNat hb, decide_eq_decide.mpr (int_le a b)]

private def rangeEnv (available offset len : Nat) : SymEnv
  | 0 => Spec.u64 available
  | 1 => Spec.u64 offset
  | _ => Spec.u64 len

private theorem returns_fits (available offset len : Nat)
    (hAvailable : available < 18446744073709551616)
    (hOffset : offset < 18446744073709551616)
    (hLen : len < 18446744073709551616) :
    Spec.Returns Captured.program "rust-path-v1::range_fits"
      [Spec.u64 available, Spec.u64 offset, Spec.u64 len]
      (.bool (decide (offset + len ≤ available))) := by
  have hEnv0 : rangeEnv available offset len 0 = Spec.u64 available := rfl
  have hEnv1 : rangeEnv available offset len 1 = Spec.u64 offset := rfl
  have hEnv2 : rangeEnv available offset len 2 = Spec.u64 len := rfl
  have hMap : ([.scalar (.var 0 .i64 false), .scalar (.var 1 .i64 false),
      .scalar (.var 2 .i64 false)] : List SymVal).map
        (SymVal.eval (rangeEnv available offset len)) =
      [Spec.u64 available, Spec.u64 offset, Spec.u64 len] := by
    dsimp only [List.map, SymVal.eval, SymScalar.eval]
    rw [hEnv0, hEnv1, hEnv2]
    dsimp only [Spec.u64]
    rw [var64 available hAvailable, var64 offset hOffset, var64 len hLen]
  have hOut : SymVal.eval (rangeEnv available offset len)
      (.bool (.cmp .le
        (.binOp .add (.cast .i128 false (.var 1 .i64 false))
          (.cast .i128 false (.var 2 .i64 false)))
        (.cast .i128 false (.var 0 .i64 false)))) =
      .bool (decide (offset + len ≤ available)) := by
    dsimp only [SymVal.eval, SymBool.eval, SymScalar.eval]
    rw [hEnv0, hEnv1, hEnv2]
    dsimp only [Spec.u64]
    rw [var64 available hAvailable, var64 offset hOffset, var64 len hLen,
      evalIntToIntCastComp_eq, evalIntToIntCastComp_eq, evalIntToIntCastComp_eq,
      widen available hAvailable, widen offset hOffset, widen len hLen]
    dsimp only
    rw [evalBinOpComp_eq .add, add_u128 offset len hOffset hLen]
    dsimp only
    rw [evalBinOpComp_eq, le_u128 (offset + len) available (sum_lt offset len hOffset hLen)
      (widen_lt hAvailable)]
  have hCheck : ∀ n : Nat, n < 18446744073709551616 →
      checkVal (Spec.u64 n) (.int .i64 false) = true := by
    intro n hn
    have hT : truncateBits .i64 (BitVec.ofNat 128 n) = BitVec.ofNat 128 n := by
      rw [← truncateBitsComp_eq]
      exact var64 n hn
    exact checkVal_int_iff.mpr ⟨BitVec.ofNat 128 n, rfl, hT⟩
  have hValid : ValidEntryArgs Captured.body_0
      [Spec.u64 available, Spec.u64 offset, Spec.u64 len] := by
    unfold ValidEntryArgs
    change checkArgsMatch [Spec.u64 available, Spec.u64 offset, Spec.u64 len]
      [.int .i64 false, .int .i64 false, .int .i64 false] = true
    rw [checkArgsMatch_cons_iff]
    refine ⟨_, _, rfl, hCheck available hAvailable, ?_⟩
    rw [checkArgsMatch_cons_iff]
    refine ⟨_, _, rfl, hCheck offset hOffset, ?_⟩
    rw [checkArgsMatch_cons_iff]
    exact ⟨_, _, rfl, hCheck len hLen, rfl⟩
  have h := symRunSteps_entry_behavior (p := Captured.program) (defId := 0)
    (body := Captured.body_0) (k := 32)
    (args := [.scalar (.var 0 .i64 false), .scalar (.var 1 .i64 false),
      .scalar (.var 2 .i64 false)])
    (out := .bool (.cmp .le
      (.binOp .add (.cast .i128 false (.var 1 .i64 false))
        (.cast .i128 false (.var 2 .i64 false)))
      (.cast .i128 false (.var 0 .i64 false))))
    rfl rfl (rangeEnv available offset len) (by rw [hMap]; exact hValid) rfl
  rw [hMap, hOut] at h
  exact ⟨0, Captured.body_0, rfl, rfl, h.2.2.1, h.2.2.2.1, h.2.2.2.2⟩

public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
  · intro id body found
    cases id with
    | zero =>
      injection found with hEq
      subst hEq
      exact AutoProve.bodyVerified_of_autoVerifyAcyclic rfl rfl rfl
    | succ id => cases found
  · intro available offset len hAvailable hOffset hLen
    exact returns_fits available offset len hAvailable hOffset hLen

end Proof
