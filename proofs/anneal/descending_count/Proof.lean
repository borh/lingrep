module
prelude
public import Expected
import Anneal.MirWp.Execution
import Anneal.MirWp.Scalars
import Anneal.AiPcc.MirPcc
import Anneal.MirSymExec
import Init.Omega
import Init.Data.Nat.Bitwise.Lemmas

namespace Proof

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Anneal.AiPcc
open Anneal.MirTotal

private theorem toNat_ofNat {n : Nat} (h : n < 340282366920938463463374607431768211456) :
    (BitVec.ofNat 128 n).toNat = n :=
  Nat.mod_eq_of_lt h

private theorem not_unsigned (w : IntWidth) (n : Nat) (h : n < intWidthModulus w) :
    evalUnOp .not (.scalar ⟨w, false, BitVec.ofNat 128 n⟩) =
      .ok (.scalar ⟨w, false, BitVec.ofNat 128 (intWidthModulus w - (n + 1))⟩) := by
  have hLe : intWidthModulus w ≤ 340282366920938463463374607431768211456 := by
    cases w <;> decide
  have hN : (BitVec.ofNat 128 n).toNat = n := toNat_ofNat (by omega)
  have hDec : decodeScalar ⟨w, false, BitVec.ofNat 128 n⟩ = Int.ofNat n := by
    rw [decodeScalar_unsigned_of_lt (by rw [hN]; exact h), hN]
  have hNot : intNot (Int.ofNat n) = Int.negSucc n := rfl
  have hBits : truncateBits w (bvOfInt 128 (Int.negSucc n)) =
      BitVec.ofNat 128 (intWidthModulus w - (n + 1)) := by
    apply bitVec_eq_of_toNat_eq
    rw [truncateBits_bvOfInt_negSucc_toNat, toNat_ofNat (by omega)]
    have hMod : Nat.mod n (intWidthModulus w) = n := Nat.mod_eq_of_lt h
    rw [hMod]
  unfold evalUnOp
  dsimp only
  rw [hDec, hNot, truncateScalar_unsigned_eq]
  dsimp only
  rw [hBits]

private theorem modulus_le (w : IntWidth) :
    intWidthModulus w ≤ 340282366920938463463374607431768211456 := by
  cases w <;> decide

private theorem cast_unsigned (wSrc wDst : IntWidth) (n : Nat)
    (h : n < intWidthModulus wSrc) :
    evalIntToIntCast (.scalar ⟨wSrc, false, BitVec.ofNat 128 n⟩) (.int wDst false) =
      .ok (.scalar ⟨wDst, false, BitVec.ofNat 128 (n % intWidthModulus wDst)⟩) := by
  have hLe := modulus_le wSrc
  have hMod : Nat.mod n (intWidthModulus wSrc) = n := Nat.mod_eq_of_lt h
  rw [evalIntToIntCast_unsigned, toNat_ofNat (by omega), hMod]
  rfl

private theorem lit32 :
    truncateBitsComp .i32 (BitVec.ofNat 128 32) = BitVec.ofNat 128 32 := by
  rw [truncateBitsComp_eq]
  exact truncateBits_of_toNat_lt (by decide)

private theorem shr32 (n : Nat) (h : n < 18446744073709551616) :
    evalBinOp .shr (.scalar ⟨.i64, false, BitVec.ofNat 128 n⟩)
        (.scalar ⟨.i32, true, BitVec.ofNat 128 32⟩) =
      .ok (.scalar ⟨.i64, false, BitVec.ofNat 128 (n / 4294967296)⟩) := by
  have hN : (BitVec.ofNat 128 n).toNat = n := toNat_ofNat (by omega)
  rw [evalBinOp_shr_unsigned_signed_rhs_eq .i64 .i32 (by rw [hN]; exact h) (by decide), hN]
  have hShift : Nat.shiftRight n (Nat.mod (BitVec.ofNat 128 32).toNat IntWidth.i64.bitWidth) =
      n / 4294967296 := Nat.shiftRight_eq_div_pow n 32
  rw [hShift]

private theorem shl32 (n : Nat) (h : n < 4294967296) :
    evalBinOp .shl (.scalar ⟨.i64, false, BitVec.ofNat 128 n⟩)
        (.scalar ⟨.i32, true, BitVec.ofNat 128 32⟩) =
      .ok (.scalar ⟨.i64, false, BitVec.ofNat 128 (n * 4294967296)⟩) := by
  have hN : (BitVec.ofNat 128 n).toNat = n := toNat_ofNat (by omega)
  have hLt : n < intWidthModulus .i64 := by
    have : n < 18446744073709551616 := by omega
    exact this
  rw [evalBinOp_shl_unsigned_signed_rhs_eq .i64 .i32 (by rw [hN]; exact hLt) (by decide), hN]
  have hShift : Nat.mod (Nat.shiftLeft n (Nat.mod (BitVec.ofNat 128 32).toNat IntWidth.i64.bitWidth))
      (intWidthModulus .i64) = n * 4294967296 := by
    have hEq : Nat.shiftLeft n (Nat.mod (BitVec.ofNat 128 32).toNat IntWidth.i64.bitWidth) =
        n * 4294967296 := Nat.shiftLeft_eq n 32
    rw [hEq]
    have : n * 4294967296 < 18446744073709551616 := by omega
    exact Nat.mod_eq_of_lt this
  rw [hShift]

private theorem words_lt (high low : Nat) (hHigh : high < 4294967296)
    (hLow : low < 4294967296) :
    high * 4294967296 < 18446744073709551616 ∧
      high * 4294967296 + low < 18446744073709551616 := by
  omega

private theorem or_words (high low : Nat) (hHigh : high < 4294967296)
    (hLow : low < 4294967296) :
    evalBinOp .bitOr (.scalar ⟨.i64, false, BitVec.ofNat 128 (high * 4294967296)⟩)
        (.scalar ⟨.i64, false, BitVec.ofNat 128 low⟩) =
      .ok (.scalar ⟨.i64, false, BitVec.ofNat 128 (high * 4294967296 + low)⟩) := by
  have hALt := (words_lt high low hHigh hLow).1
  have hSum := (words_lt high low hHigh hLow).2
  have hBLt : low < 18446744073709551616 := Nat.lt_trans hLow (by decide)
  have hA : (BitVec.ofNat 128 (high * 4294967296)).toNat = high * 4294967296 :=
    toNat_ofNat (Nat.lt_trans hALt (by decide))
  have hB : (BitVec.ofNat 128 low).toNat = low :=
    toNat_ofNat (Nat.lt_trans hBLt (by decide))
  have hSumN : (BitVec.ofNat 128 (high * 4294967296 + low)).toNat = high * 4294967296 + low :=
    toNat_ofNat (Nat.lt_trans hSum (by decide))
  rw [evalBinOp_bitOr_eq .i64 false _ _ (by rw [hA]; exact hALt) (by rw [hB]; exact hBLt),
    hA, hB]
  have hOr : Nat.lor (high * 4294967296) low = high * 4294967296 + low := by
    have hShift : Nat.shiftLeft high 32 = high * 4294967296 := Nat.shiftLeft_eq high 32
    have hAdd := Nat.shiftLeft_add_eq_or_of_lt (i := 32) hLow high
    rw [← hShift]
    exact hAdd.symm
  rw [hOr]
  rw [truncateBits_of_toNat_lt (by rw [hSumN]; exact hSum)]

private theorem var64 (n : Nat) (h : n < 18446744073709551616) :
    truncateBitsComp .i64 (BitVec.ofNat 128 n) = BitVec.ofNat 128 n := by
  rw [truncateBitsComp_eq]
  exact truncateBits_of_toNat_lt (by rw [toNat_ofNat (by omega)]; exact h)

private theorem var32 (n : Nat) (h : n < 4294967296) :
    truncateBitsComp .i32 (BitVec.ofNat 128 n) = BitVec.ofNat 128 n := by
  rw [truncateBitsComp_eq]
  exact truncateBits_of_toNat_lt (by rw [toNat_ofNat (by omega)]; exact h)

private theorem not64 (n : Nat) (h : n < 18446744073709551616) :
    evalUnOp .not (.scalar ⟨.i64, false, BitVec.ofNat 128 n⟩) =
      .ok (.scalar ⟨.i64, false, BitVec.ofNat 128 (18446744073709551616 - (n + 1))⟩) :=
  not_unsigned .i64 n h

private theorem high_eval (c : Nat) (hc : c < 18446744073709551616) :
    SymVal.eval (fun _ => Spec.u64 c)
      (.scalar (.cast .i32 false (.shift .shr (.unOp .not (.var 0 .i64 false))
        (.lit ⟨.i32, true, BitVec.ofNat 128 32⟩)))) =
    Spec.u32 ((18446744073709551616 - (c + 1)) / 4294967296) := by
  have hCast := cast_unsigned .i64 .i32 ((18446744073709551616 - (c + 1)) / 4294967296)
    (by have : (18446744073709551616 - (c + 1)) / 4294967296 < 18446744073709551616 := by omega
        exact this)
  have hSmall : (18446744073709551616 - (c + 1)) / 4294967296 % intWidthModulus .i32 =
      (18446744073709551616 - (c + 1)) / 4294967296 := by
    have : (18446744073709551616 - (c + 1)) / 4294967296 < 4294967296 := by omega
    exact Nat.mod_eq_of_lt this
  rw [hSmall] at hCast
  dsimp only [SymVal.eval, SymScalar.eval, Spec.u64, Spec.u32]
  rw [var64 c hc, evalUnOpComp_eq, not64 c hc]
  dsimp only
  rw [lit32, evalBinOpComp_eq, shr32 _ (by omega)]
  dsimp only
  rw [evalIntToIntCastComp_eq, hCast]

private theorem low_eval (c : Nat) (hc : c < 18446744073709551616) :
    SymVal.eval (fun _ => Spec.u64 c)
      (.scalar (.cast .i32 false (.unOp .not (.var 0 .i64 false)))) =
    Spec.u32 ((18446744073709551616 - (c + 1)) % 4294967296) := by
  have hCast := cast_unsigned .i64 .i32 (18446744073709551616 - (c + 1))
    (by have : 18446744073709551616 - (c + 1) < 18446744073709551616 := by omega
        exact this)
  dsimp only [SymVal.eval, SymScalar.eval, Spec.u64, Spec.u32]
  rw [var64 c hc, evalUnOpComp_eq, not64 c hc]
  dsimp only
  rw [evalIntToIntCastComp_eq, hCast]
  rfl

private theorem count_eval (env : SymEnv) (high low : Nat)
    (hHigh : high < 4294967296) (hLow : low < 4294967296)
    (hEnv0 : env 0 = Spec.u32 high) (hEnv1 : env 1 = Spec.u32 low) :
    SymVal.eval env
      (.scalar (.unOp .not (.binOp .bitOr
        (.shift .shl (.cast .i64 false (.var 0 .i32 false))
          (.lit ⟨.i32, true, BitVec.ofNat 128 32⟩))
        (.cast .i64 false (.var 1 .i32 false))))) =
    Spec.u64 (18446744073709551616 - (high * 4294967296 + low + 1)) := by
  have hWiden : ∀ n : Nat, n < 4294967296 →
      evalIntToIntCast (.scalar ⟨.i32, false, BitVec.ofNat 128 n⟩) (.int .i64 false) =
        .ok (.scalar ⟨.i64, false, BitVec.ofNat 128 n⟩) := by
    intro n hn
    have hCast := cast_unsigned .i32 .i64 n hn
    have hSmall : n % intWidthModulus .i64 = n := by
      have : n < 18446744073709551616 := by omega
      exact Nat.mod_eq_of_lt this
    rw [hSmall] at hCast
    exact hCast
  have hSum := (words_lt high low hHigh hLow).2
  dsimp only [SymVal.eval, SymScalar.eval]
  rw [hEnv0, hEnv1]
  dsimp only [Spec.u64, Spec.u32]
  rw [var32 high hHigh, var32 low hLow, evalIntToIntCastComp_eq, evalIntToIntCastComp_eq,
    hWiden high hHigh, hWiden low hLow]
  dsimp only
  rw [lit32, evalBinOpComp_eq .shl, shl32 high hHigh]
  dsimp only
  rw [evalBinOpComp_eq, or_words high low hHigh hLow]
  dsimp only
  rw [evalUnOpComp_eq, not64 _ hSum]

private theorem valid_u64 (n : Nat) (h : n < 18446744073709551616) :
    checkVal (Spec.u64 n) (.int .i64 false) = true := by
  have hT : truncateBits .i64 (BitVec.ofNat 128 n) = BitVec.ofNat 128 n := by
    rw [← truncateBitsComp_eq]
    exact var64 n h
  exact checkVal_int_iff.mpr ⟨BitVec.ofNat 128 n, rfl, hT⟩

private theorem valid_u32 (n : Nat) (h : n < 4294967296) :
    checkVal (Spec.u32 n) (.int .i32 false) = true := by
  have hT : truncateBits .i32 (BitVec.ofNat 128 n) = BitVec.ofNat 128 n := by
    rw [← truncateBitsComp_eq]
    exact var32 n h
  exact checkVal_int_iff.mpr ⟨BitVec.ofNat 128 n, rfl, hT⟩

private theorem returns_high (c : Nat) (hc : c < 18446744073709551616) :
    Spec.Returns Captured.program "rust-path-v1::descending_high" [Spec.u64 c]
      (Spec.u32 ((18446744073709551616 - (c + 1)) / 4294967296)) := by
  have hMap : ([.scalar (.var 0 .i64 false)] : List SymVal).map
      (SymVal.eval (fun _ => Spec.u64 c)) = [Spec.u64 c] := by
    dsimp only [List.map, SymVal.eval, SymScalar.eval, Spec.u64]
    rw [var64 c hc]
  have hValid : ValidEntryArgs Captured.body_0 [Spec.u64 c] := by
    unfold ValidEntryArgs
    change checkArgsMatch [Spec.u64 c] [.int .i64 false] = true
    rw [checkArgsMatch_cons_iff]
    exact ⟨_, _, rfl, valid_u64 c hc, rfl⟩
  have h := symRun_entry_behavior (p := Captured.program) (defId := 0)
    (body := Captured.body_0) (fuel := 32) (args := [.scalar (.var 0 .i64 false)])
    (out := .scalar (.cast .i32 false (.shift .shr (.unOp .not (.var 0 .i64 false))
      (.lit ⟨.i32, true, BitVec.ofNat 128 32⟩))))
    rfl rfl (fun _ => Spec.u64 c) (by rw [hMap]; exact hValid) rfl
  rw [hMap, high_eval c hc] at h
  exact ⟨0, Captured.body_0, rfl, rfl, h.2.2.1, h.2.2.2.1, h.2.2.2.2⟩

private theorem returns_low (c : Nat) (hc : c < 18446744073709551616) :
    Spec.Returns Captured.program "rust-path-v1::descending_low" [Spec.u64 c]
      (Spec.u32 ((18446744073709551616 - (c + 1)) % 4294967296)) := by
  have hMap : ([.scalar (.var 0 .i64 false)] : List SymVal).map
      (SymVal.eval (fun _ => Spec.u64 c)) = [Spec.u64 c] := by
    dsimp only [List.map, SymVal.eval, SymScalar.eval, Spec.u64]
    rw [var64 c hc]
  have hValid : ValidEntryArgs Captured.body_1 [Spec.u64 c] := by
    unfold ValidEntryArgs
    change checkArgsMatch [Spec.u64 c] [.int .i64 false] = true
    rw [checkArgsMatch_cons_iff]
    exact ⟨_, _, rfl, valid_u64 c hc, rfl⟩
  have h := symRun_entry_behavior (p := Captured.program) (defId := 1)
    (body := Captured.body_1) (fuel := 32) (args := [.scalar (.var 0 .i64 false)])
    (out := .scalar (.cast .i32 false (.unOp .not (.var 0 .i64 false))))
    rfl rfl (fun _ => Spec.u64 c) (by rw [hMap]; exact hValid) rfl
  rw [hMap, low_eval c hc] at h
  exact ⟨1, Captured.body_1, rfl, rfl, h.2.2.1, h.2.2.2.1, h.2.2.2.2⟩

private def wordsEnv (high low : Nat) : SymEnv
  | 0 => Spec.u32 high
  | _ => Spec.u32 low

private theorem returns_count (high low : Nat) (hHigh : high < 4294967296)
    (hLow : low < 4294967296) :
    Spec.Returns Captured.program "rust-path-v1::descending_count"
      [Spec.u32 high, Spec.u32 low]
      (Spec.u64 (18446744073709551616 - (high * 4294967296 + low + 1))) := by
  have hEnv0 : wordsEnv high low 0 = Spec.u32 high := rfl
  have hEnv1 : wordsEnv high low 1 = Spec.u32 low := rfl
  have hMap : ([.scalar (.var 0 .i32 false), .scalar (.var 1 .i32 false)] : List SymVal).map
      (SymVal.eval (wordsEnv high low)) = [Spec.u32 high, Spec.u32 low] := by
    dsimp only [List.map, SymVal.eval, SymScalar.eval]
    rw [hEnv0, hEnv1]
    dsimp only [Spec.u32]
    rw [var32 high hHigh, var32 low hLow]
  have hValid : ValidEntryArgs Captured.body_2 [Spec.u32 high, Spec.u32 low] := by
    unfold ValidEntryArgs
    change checkArgsMatch [Spec.u32 high, Spec.u32 low] [.int .i32 false, .int .i32 false] = true
    rw [checkArgsMatch_cons_iff]
    refine ⟨_, _, rfl, valid_u32 high hHigh, ?_⟩
    rw [checkArgsMatch_cons_iff]
    exact ⟨_, _, rfl, valid_u32 low hLow, rfl⟩
  have h := symRunSteps_entry_behavior (p := Captured.program) (defId := 2)
    (body := Captured.body_2) (k := 32)
    (args := [.scalar (.var 0 .i32 false), .scalar (.var 1 .i32 false)])
    (out := .scalar (.unOp .not (.binOp .bitOr
      (.shift .shl (.cast .i64 false (.var 0 .i32 false))
        (.lit ⟨.i32, true, BitVec.ofNat 128 32⟩))
      (.cast .i64 false (.var 1 .i32 false)))))
    rfl rfl (wordsEnv high low) (by rw [hMap]; exact hValid) rfl
  rw [hMap, count_eval (wordsEnv high low) high low hHigh hLow hEnv0 hEnv1] at h
  exact ⟨2, Captured.body_2, rfl, rfl, h.2.2.1, h.2.2.2.1, h.2.2.2.2⟩

private theorem digits (c : Nat) (hc : c < 18446744073709551616) :
    (18446744073709551616 - (c + 1)) / 4294967296 < 4294967296 ∧
    (18446744073709551616 - (c + 1)) % 4294967296 < 4294967296 ∧
    (18446744073709551616 - (c + 1)) / 4294967296 * 4294967296 +
      (18446744073709551616 - (c + 1)) % 4294967296 + c = 18446744073709551615 ∧
    18446744073709551616 -
      ((18446744073709551616 - (c + 1)) / 4294967296 * 4294967296 +
        (18446744073709551616 - (c + 1)) % 4294967296 + 1) = c := by
  omega

public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
  · intro id body found
    cases id with
    | zero =>
      injection found with hEq
      subst hEq
      exact AutoProve.bodyVerified_of_autoVerifyAcyclic rfl rfl rfl
    | succ id =>
      cases id with
      | zero =>
        injection found with hEq
        subst hEq
        exact AutoProve.bodyVerified_of_autoVerifyAcyclic rfl rfl rfl
      | succ id =>
        cases id with
        | zero =>
          injection found with hEq
          subst hEq
          exact AutoProve.bodyVerified_of_autoVerifyAcyclic rfl rfl rfl
        | succ id => cases found
  · intro count hCount
    have hDigits := digits count hCount
    have hCount' := returns_count _ _ hDigits.1 hDigits.2.1
    rw [hDigits.2.2.2] at hCount'
    exact ⟨_, _, hDigits.1, hDigits.2.1, hDigits.2.2.1,
      returns_high count hCount, returns_low count hCount, hCount'⟩

end Proof
