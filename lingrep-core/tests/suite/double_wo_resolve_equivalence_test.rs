// Exempt test code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(clippy::panic, clippy::unwrap_used)]

use lingrep_core::fsm::{CompileLimits, CompiledCatalog, Match, PatternSource, compile_catalog};
use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo};

/// Live tracked cascade catalog (`patterns/argument-structure/double-wo.lx`).
const DOUBLE_WO_CASCADE: &str = include_str!("../../../patterns/argument-structure/double-wo.lx");

/// Resolve-based variant of `double-wo.lx` with cascade preludes replaced by
/// `priority_order` metadata and a policy `resolve` statement.
/// `both_forms_declare_the_same_buckets` checks bucket-name parity against
/// `DOUBLE_WO_CASCADE`.
const DOUBLE_WO_RESOLVE: &str = r#"
defaults
  source: "research query, 2重を格 exclusion classification"
  status: "experimental"
end

set DOUBLE_WO_NON_CONTENT := {動詞, 助動詞, 補助記号}.

set DOUBLE_WO_ADVERBIAL_ANCHORS := {
  対象, 理由, 基, 機, 機会, 目的, 前提, 参考, 背景, 基準, 目標,
  目途, めど, メド, 目安, 舞台, 境, 皮切り, 先頭, 合言葉,
  名目, 担保, 拠点, 武器, キーワード, 条件, ベース, バック,
  根拠, 口実, 手, 軸, 頼り, 材料, 原料, テコ, 梃子, ネタ,
  ヒント, モデル, 主体, 中心, テーマ, きっかけ, 契機, もと,
  巡, 通じ, 巡り
}.

role: "helper"
fragment double_wo_particle :=
  [unidic.orthbase=を & unidic.pos1=助詞 & unidic.pos2=格助詞].

role: "helper"
fragment double_wo_anchor :=
  [unidic.pos1 not in @DOUBLE_WO_NON_CONTENT].

role: "helper"
fragment double_wo_gap :=
  [unidic.orthbase!=を & unidic.pos1 not in @DOUBLE_WO_NON_CONTENT].

test double_wo_boundary := text=\u3000.

role: "helper"
fragment double_wo_non_boundary_gap :=
  [unidic.orthbase!=を & !@double_wo_boundary
   & unidic.pos1 not in @DOUBLE_WO_NON_CONTENT].

role: "helper"
fragment double_wo_fragment_boundary :=
  [@double_wo_boundary].

role: "helper"
fragment double_wo_non_boundary_suffix :=
  (@double_wo_non_boundary_gap){0,8}
  @double_wo_particle
  @double_wo_anchor.

role: "helper"
fragment double_wo_fragment_boundary_body :=
  @double_wo_particle
  @double_wo_anchor
  (
    (
      (@double_wo_non_boundary_gap)*
      @double_wo_fragment_boundary
      (@double_wo_gap)*
    ) & []{1,8}
  )
  @double_wo_particle
  @double_wo_anchor.

role: "helper"
fragment double_wo_adverbial_anchor :=
  [unidic.orthbase in @DOUBLE_WO_ADVERBIAL_ANCHORS & unidic.pos1 not in @DOUBLE_WO_NON_CONTENT].

role: "helper"
fragment double_wo_adverbial_body :=
  @double_wo_particle
  @double_wo_adverbial_anchor
  @double_wo_non_boundary_suffix.

role: "helper"
fragment double_wo_focus_anchor :=
  [unidic.orthbase in {も, さえ}
   & unidic.pos1 not in @DOUBLE_WO_NON_CONTENT].

role: "helper"
fragment double_wo_focus_body :=
  @double_wo_particle
  @double_wo_focus_anchor
  @double_wo_non_boundary_suffix.

role: "helper"
fragment double_wo_lexicalized_anchor :=
  [unidic.orthbase in {首, 声, 口, 目}
   & unidic.pos1 not in @DOUBLE_WO_NON_CONTENT].

role: "helper"
fragment double_wo_lexicalized_body :=
  @double_wo_particle
  @double_wo_lexicalized_anchor
  @double_wo_non_boundary_suffix.

role: "helper"
fragment double_wo_directional_anchor :=
  [unidic.orthbase in {
    上, 下, 前, 後ろ, 高, 低, 大, 小, 厚, 薄, 長, 短, 強, 弱, 多, 少, 濃
  } & unidic.pos1 not in @DOUBLE_WO_NON_CONTENT].

role: "helper"
fragment double_wo_directional_ni :=
  [unidic.orthbase=に & unidic.pos1 not in @DOUBLE_WO_NON_CONTENT].

role: "helper"
fragment double_wo_directional_body :=
  @double_wo_particle
  @double_wo_directional_anchor
  @double_wo_directional_ni
  (@double_wo_non_boundary_gap){0,7}
  @double_wo_particle
  @double_wo_anchor.

role: "helper"
fragment double_wo_malformed_anchor :=
  [unidic.orthbase in {を, り}
   & unidic.pos1 not in @DOUBLE_WO_NON_CONTENT].

role: "helper"
fragment double_wo_malformed_body :=
  @double_wo_particle
  @double_wo_malformed_anchor
  @double_wo_non_boundary_suffix.

role: "research"
category: "重複を格調査"
subcategory: "断片境界による除外"
examples: ["を予防　高血圧を抑制"]
groups: ["double_wo"]
priority_order: 0
pattern double_wo_exclude_fragment_boundary :=
  @double_wo_fragment_boundary_body.

role: "research"
category: "重複を格調査"
subcategory: "副詞的アンカーによる除外"
examples: ["を対象にアンケート調査を実施"]
groups: ["double_wo"]
priority_order: 0
pattern double_wo_exclude_adverbial_anchor :=
  @double_wo_adverbial_body.

role: "research"
category: "重複を格調査"
subcategory: "係助詞による除外"
examples: ["をも世をも"]
groups: ["double_wo"]
priority_order: 1
pattern double_wo_exclude_focus_marker :=
  @double_wo_focus_body.

role: "research"
category: "重複を格調査"
subcategory: "語彙化アンカーによる除外"
examples: ["を首を長くして待つ"]
groups: ["double_wo"]
priority_order: 2
pattern double_wo_exclude_lexicalized_anchor :=
  @double_wo_lexicalized_body.

role: "research"
category: "重複を格調査"
subcategory: "方向・尺度フレームによる除外"
examples: ["を上に左手を下"]
counterexamples: ["を上へ左手を下"]
groups: ["double_wo"]
priority_order: 3
pattern double_wo_exclude_directional_frame :=
  @double_wo_directional_body.

role: "research"
category: "重複を格調査"
subcategory: "解析ノイズによる除外"
examples: ["をり列を項目"]
groups: ["double_wo"]
priority_order: 4
pattern double_wo_exclude_malformed_first_anchor :=
  @double_wo_malformed_body.

role: "research"
category: "重複を格調査"
subcategory: "未除外候補"
examples: ["氏名を住所を備考に入力した"]
groups: ["double_wo"]
priority_order: 5
pattern double_wo_candidate :=
  @double_wo_particle
  @double_wo_anchor
  @double_wo_non_boundary_suffix.

policy
  resolve %double_wo rank: [longest, priority_order, start, end, pattern].
end
"#;

fn compiled(name: &str, source: &str) -> CompiledCatalog {
    compile_catalog(PatternSource::named(name, source), CompileLimits::default())
        .expect("catalog must compile")
        .matcher
}

fn token(orth_base: &str, pos1: &str, pos2: &str) -> TokenInfo {
    let mut token = TokenInfo::default();
    token.set(TokenAttributeIndex::Orth, orth_base.into());
    token.set(TokenAttributeIndex::OrthBase, orth_base.into());
    token.set(TokenAttributeIndex::Pos1, pos1.into());
    token.set(TokenAttributeIndex::Pos2, pos2.into());
    token
}

fn wo() -> TokenInfo {
    token("を", "助詞", "格助詞")
}

fn noun(orth: &str) -> TokenInfo {
    token(orth, "名詞", "普通名詞-一般")
}

fn published(matcher: &CompiledCatalog, tokens: &[TokenInfo]) -> Vec<Match> {
    matcher
        .try_find_published_matches(tokens)
        .expect("no admit statement, so anchor resolution cannot fail")
}

fn summarized(matches: &[Match]) -> Vec<(String, usize, usize)> {
    matches
        .iter()
        .map(|matched| (matched.pattern.to_string(), matched.start, matched.end))
        .collect()
}

fn assert_resolve_invents_nothing(cascade: &[Match], resolve: &[Match]) {
    for record in resolve {
        assert!(
            cascade.contains(record),
            "the resolve form must only drop records, never invent one: {record:?}"
        );
    }
}

#[test]
fn cross_start_overlap_diverges() {
    let tokens = vec![
        wo(),
        noun("住所"),
        wo(),
        noun("対象"),
        noun("欄"),
        wo(),
        noun("備考"),
    ];

    let cascade = published(&compiled("double-wo-cascade", DOUBLE_WO_CASCADE), &tokens);
    let resolve = published(&compiled("double-wo-resolve", DOUBLE_WO_RESOLVE), &tokens);

    assert_eq!(
        summarized(&cascade),
        vec![
            ("double_wo_candidate".to_string(), 0, 4),
            ("double_wo_exclude_adverbial_anchor".to_string(), 2, 7),
        ],
        "the cascade classifies each start independently and publishes both"
    );
    assert_eq!(
        summarized(&resolve),
        vec![("double_wo_exclude_adverbial_anchor".to_string(), 2, 7)],
        "the resolve overlap contest keeps only the longest record"
    );
    assert_resolve_invents_nothing(&cascade, &resolve);
}

#[test]
fn cross_start_overlap_inverts_bucket_priority() {
    let tokens = vec![wo(), wo(), noun("対象"), noun("欄"), wo(), noun("調査")];

    let cascade = published(&compiled("double-wo-cascade", DOUBLE_WO_CASCADE), &tokens);
    let resolve = published(&compiled("double-wo-resolve", DOUBLE_WO_RESOLVE), &tokens);

    assert_eq!(
        summarized(&cascade),
        vec![
            ("double_wo_exclude_malformed_first_anchor".to_string(), 0, 6),
            ("double_wo_exclude_adverbial_anchor".to_string(), 1, 6),
        ],
    );
    assert_eq!(
        summarized(&resolve),
        vec![("double_wo_exclude_malformed_first_anchor".to_string(), 0, 6)],
        "longest ranks before priority_order, so priority 4 eliminates priority 0"
    );
    assert_resolve_invents_nothing(&cascade, &resolve);
}

#[test]
fn both_forms_declare_the_same_buckets() {
    let cascade = compiled("double-wo-cascade", DOUBLE_WO_CASCADE);
    let resolve = compiled("double-wo-resolve", DOUBLE_WO_RESOLVE);

    let names = |matcher: &CompiledCatalog| {
        matcher
            .patterns()
            .keys()
            .map(std::string::ToString::to_string)
            .collect::<Vec<_>>()
    };

    assert_eq!(
        names(&cascade),
        names(&resolve),
        "DOUBLE_WO_RESOLVE buckets must match patterns/argument-structure/double-wo.lx"
    );
}

#[test]
fn single_start_witnesses_match() {
    let particle = |orth: &str| token(orth, "助詞", "係助詞");
    let cases: Vec<(&str, Vec<TokenInfo>)> = vec![
        (
            "adverbial",
            vec![
                wo(),
                noun("対象"),
                particle("に"),
                noun("調査"),
                wo(),
                noun("実施"),
            ],
        ),
        (
            "fragment-boundary (U+3000 tagged 空白)",
            vec![
                wo(),
                noun("対象"),
                token("\u{3000}", "空白", "*"),
                noun("調査"),
                wo(),
                noun("実施"),
            ],
        ),
        (
            "fragment-boundary (U+3000 not tagged 空白)",
            vec![
                wo(),
                noun("氏名"),
                token("\u{3000}", "名詞", "普通名詞-一般"),
                noun("欄"),
                wo(),
                noun("住所"),
            ],
        ),
        (
            "focus",
            vec![wo(), particle("も"), noun("世"), wo(), noun("見る")],
        ),
        (
            "lexicalized",
            vec![wo(), noun("首"), noun("長く"), wo(), noun("待つ")],
        ),
        (
            "directional",
            vec![
                wo(),
                noun("上"),
                particle("に"),
                noun("左手"),
                wo(),
                noun("下"),
            ],
        ),
        (
            "malformed",
            vec![wo(), noun("り"), noun("列"), wo(), noun("項目")],
        ),
        (
            "candidate",
            vec![wo(), noun("住所"), noun("欄"), wo(), noun("備考")],
        ),
    ];

    let cascade = compiled("double-wo-cascade", DOUBLE_WO_CASCADE);
    let resolve = compiled("double-wo-resolve", DOUBLE_WO_RESOLVE);

    for (label, tokens) in cases {
        let from_cascade = published(&cascade, &tokens);
        let from_resolve = published(&resolve, &tokens);
        assert!(
            !from_cascade.is_empty(),
            "{label}: the witness must reach its bucket"
        );
        assert_eq!(
            from_cascade, from_resolve,
            "{label}: at a single start the two forms publish identical records"
        );
    }
}
