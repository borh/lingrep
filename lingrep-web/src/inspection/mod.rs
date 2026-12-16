mod catalog;
mod constellation;
mod projector;
mod snapshot;

pub use catalog::{TOKEN_FIELD_CATALOG, TokenFieldGroupKey, TokenFieldMeta};
pub use constellation::{
    CompositionGap, CompositionItem, CompositionRegion, Constellation, ConstellationGroup,
    ConstellationMatch, OverlapCandidate, PublishedEvidence, SentencePatternAnalysis,
    overlapping_candidates, project_sentence_patterns,
};
pub use projector::{
    CaptureInspection, CaptureLane, CaptureOrdinal, InspectedToken, InspectionProjector,
    MatchInspection, ResolvedCapture, TokenField, TokenFieldGroup, TokenInspection, TokenRole,
    TokenSummary, assign_capture_lanes,
};
pub use snapshot::{InspectionError, SnapshotInspector};
pub const WHOLE_SENTENCE_CONTEXT: usize = usize::MAX;

/// Keep boundary spaces in the context so the key equals the counted surface.
/// An empty match has no highlighted token and leaves all text on the left.
pub(crate) fn kwic_orth_split(
    tokens: &dyn lingrep_core::token_match::TokenSequence,
    span: std::ops::Range<usize>,
) -> (String, String, String) {
    let mut fields = Default::default();
    write_kwic(&mut fields, tokens, span, usize::MAX);
    let [left, key, right] = fields;
    (left, key, right)
}

pub(crate) fn write_kwic(
    fields: &mut [String; 3],
    tokens: &dyn lingrep_core::token_match::TokenSequence,
    span: std::ops::Range<usize>,
    max_bytes: usize,
) {
    use lingrep_core::token_match::{display_space_before, push_display_text_bounded};

    fields.iter_mut().for_each(String::clear);
    let [left, key, right] = fields;
    if span.is_empty() || span.start >= tokens.len() {
        push_display_text_bounded(left, tokens, 0..tokens.len(), max_bytes);
        return;
    }
    if push_display_text_bounded(left, tokens, 0..span.start, max_bytes)
        && left.len() < max_bytes
        && display_space_before(tokens, span.start)
    {
        left.push(' ');
    }
    if max_bytes > 0 && display_space_before(tokens, span.end) {
        right.push(' ');
    }
    push_display_text_bounded(right, tokens, span.end..tokens.len(), max_bytes);
    push_display_text_bounded(key, tokens, span, max_bytes);
}

#[cfg(test)]
mod kwic_split_tests {
    use super::*;
    use lingrep_core::token_match::TokenInfo;

    fn tok(orth: &str) -> TokenInfo {
        TokenInfo::default().with_orth(orth)
    }

    #[test]
    fn kwic_orth_split_partitions_left_key_right() {
        let tokens = vec![tok("だと"), tok("思っ"), tok("た"), tok("のは")];
        let (left, key, right) = kwic_orth_split(&tokens, 1..3);
        assert_eq!(left, "だと");
        assert_eq!(key, "思った");
        assert_eq!(right, "のは");
    }

    #[test]
    fn kwic_orth_split_keeps_the_spaces_the_source_has_between_tokens() {
        use lingrep_core::testing::helpers::placed_tokens;
        let split = |source: &str, words: &[&str], span| {
            kwic_orth_split(&placed_tokens(source, words), span)
        };
        assert_eq!(
            split(
                "I saw NHK news today",
                &["I", "saw", "NHK", "news", "today"],
                2..4
            ),
            ("I saw ".into(), "NHK news".into(), " today".into())
        );
        // UniDic splits a half-width Latin word into letters.
        assert_eq!(
            split(
                "昨日 NHK news を見た。",
                &[
                    "昨日", "N", "H", "K", "n", "e", "w", "s", "を", "見", "た", "。"
                ],
                1..4
            ),
            ("昨日 ".into(), "NHK".into(), " news を見た。".into())
        );
        assert_eq!(
            split(
                "昨日はニュースを見た。",
                &["昨日", "は", "ニュース", "を", "見", "た", "。"],
                2..4
            ),
            ("昨日は".into(), "ニュースを".into(), "見た。".into())
        );
    }

    #[test]
    fn kwic_orth_split_without_spans_spaces_adjacent_spaced_script_tokens() {
        // tokens (idx 0..7): 前 DNA machine learning 解析 model 評価, match 2..5.
        // Without source spans a space is guessed between two letters of a
        // spaced script: DNA→machine, which ends `left`, and machine→learning.
        let tokens = vec![
            tok("前"),
            tok("DNA"),
            tok("machine"),
            tok("learning"),
            tok("解析"),
            tok("model"),
            tok("評価"),
        ];
        let (left, key, right) = kwic_orth_split(&tokens, 2..5);
        assert_eq!(left, "前DNA ");
        assert_eq!(key, "machine learning解析");
        assert_eq!(right, "model評価");
    }

    #[test]
    fn kwic_orth_split_missing_orth_is_transparent_within_a_field() {
        use lingrep_core::token_match::{CharSpan, TokenInfoSentence};
        let tokens = TokenInfoSentence::new(
            vec![tok("alpha"), TokenInfo::default(), tok("beta"), tok("key")],
            Some(std::sync::Arc::new(vec![
                CharSpan::new(0, 5),
                CharSpan::new(5, 6),
                CharSpan::new(7, 11),
                CharSpan::new(11, 14),
            ])),
        );
        let (left, key, right) = kwic_orth_split(&tokens, 3..4);
        assert_eq!(left, "alpha beta");
        assert_eq!(key, "key");
        assert_eq!(right, "");
    }

    #[test]
    fn kwic_orth_split_shows_the_surface_where_text_is_folded() {
        let folded = |text: &str, surface: &str| tok(text).with_surface(surface);
        let tokens = vec![tok("左"), folded("AB", "ＡＢ"), folded("U", "Ｕ")];
        assert_eq!(
            kwic_orth_split(&tokens, 1..2),
            ("左".into(), "ＡＢ".into(), "Ｕ".into())
        );
    }

    fn none_tok() -> TokenInfo {
        TokenInfo::default() // orth = None
    }

    #[test]
    fn degenerate_all_none_match_span_has_empty_display_text() {
        // All-None degenerate record: matched tokens carry no orth.
        let tokens: Vec<TokenInfo> = vec![none_tok(), none_tok(), none_tok()];
        let span = 0..2;
        let (left, key, right) = kwic_orth_split(&tokens, span);
        assert_eq!((left.as_str(), key.as_str(), right.as_str()), ("", "", ""));
        // The match is not hidden in a way that breaks the invariant: the key
        // text is empty, but the match span offsets (and upstream detection)
        // still mark it.
        assert_eq!(key, "", "all-None match span → empty key text");
    }

    #[test]
    fn degenerate_mixed_none_in_key_is_transparent() {
        // [Some("a"), None, Some("b")] in the key field: the token without a
        // text contributes nothing, and no space is guessed beside it.
        let t1 = TokenInfo::default().with_orth("a");
        let t2 = TokenInfo::default(); // None
        let t3 = TokenInfo::default().with_orth("b");
        let tokens = vec![t1, t2, t3];
        let span = 0..3; // whole span is the key
        let (left, key, right) = kwic_orth_split(&tokens, span);
        assert_eq!(key, "ab");
        assert_eq!((left.as_str(), right.as_str()), ("", ""));
    }
}
