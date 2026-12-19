//! Compares catalog declarations with the loaded dictionary name; mismatches produce notices.

use lingrep_core::fsm::CompiledCatalog;

/// Infers the dictionary name from the final path component, removing `.dic` or `.dic.zst`.
#[must_use]
pub fn dictionary_name_from_path(path: &str) -> Option<&str> {
    let file_name = path.rsplit('/').next()?;
    let stem = file_name
        .strip_suffix(".dic.zst")
        .or_else(|| file_name.strip_suffix(".dic"))
        .unwrap_or(file_name);
    (!stem.is_empty()).then_some(stem)
}

/// Strips a trailing all-digit `-`-separated release suffix (for example,
/// `unidic-cwj-202512` -> `unidic-cwj`); non-final digit segments are preserved.
#[must_use]
pub fn strip_release_version(name: &str) -> &str {
    match name.rsplit_once('-') {
        Some((head, tail))
            if !head.is_empty() && !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) =>
        {
            head
        }
        _ => name,
    }
}

/// Returns a mismatch notice after removing the dictionary's release suffix, or `None`
/// when declarations are absent or compatible.
#[must_use]
pub fn binding_mismatch(matcher: &CompiledCatalog, dictionary_path: &str) -> Option<String> {
    let loaded = dictionary_name_from_path(dictionary_path)?;
    let loaded_family = strip_release_version(loaded);
    match matcher.analyzer_compatibility("vibrato", Some(loaded_family), None, "input") {
        lingrep_core::fsm::AnalyzerCompatibility::Unspecified
        | lingrep_core::fsm::AnalyzerCompatibility::Compatible => return None,
        lingrep_core::fsm::AnalyzerCompatibility::Mismatch => {}
    }
    Some(format!(
        "catalog analyzer declarations do not admit Vibrato resource `{loaded_family}` \
         (loaded as `{loaded}`); matching results may differ"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingrep_core::fsm::{CompileLimits, PatternSource, compile_catalog};

    fn matcher(text: &str) -> CompiledCatalog {
        compile_catalog(
            PatternSource::named("test.lx", text),
            CompileLimits::default(),
        )
        .expect("catalog compiles")
        .matcher
    }

    const CWJ: &str = "/nix/store/x/share/vibrato/unidic-cwj-202512.dic.zst";
    const CSJ: &str = "/nix/store/x/share/vibrato/unidic-csj-202512.dic.zst";
    const EDO: &str = "/nix/store/x/share/vibrato/unidic-kinsei-edo-202512.dic.zst";

    #[test]
    fn a_nix_store_dictionary_path_yields_its_release_name() {
        assert_eq!(dictionary_name_from_path(CWJ), Some("unidic-cwj-202512"));
    }

    #[test]
    fn an_uncompressed_dictionary_and_a_bare_name_both_resolve() {
        assert_eq!(
            dictionary_name_from_path("/tmp/unidic-csj-202512.dic"),
            Some("unidic-csj-202512")
        );
        assert_eq!(
            dictionary_name_from_path("unidic-cwj-202512"),
            Some("unidic-cwj-202512")
        );
    }

    #[test]
    fn a_path_with_no_file_name_yields_nothing() {
        assert_eq!(dictionary_name_from_path(""), None);
        assert_eq!(dictionary_name_from_path("/some/dir/"), None);
    }

    #[test]
    fn a_release_version_is_dropped_but_a_name_component_is_not() {
        assert_eq!(strip_release_version("unidic-cwj-202512"), "unidic-cwj");
        assert_eq!(
            strip_release_version("unidic-kinsei-edo-202512"),
            "unidic-kinsei-edo"
        );
        assert_eq!(
            strip_release_version("unidic-kindai-bungo"),
            "unidic-kindai-bungo"
        );
        assert_eq!(strip_release_version("sudachi-c"), "sudachi-c");
    }

    #[test]
    fn undeclared_catalog_returns_no_mismatch_notice() {
        assert_eq!(binding_mismatch(&matcher("p := [text=猫].\n"), CWJ), None);
    }

    #[test]
    fn matching_declaration_returns_no_mismatch_notice() {
        let pattern =
            "analyzer: { family: \"vibrato\", resource: \"unidic-cwj\" }\np := [text=猫].\n";
        assert_eq!(binding_mismatch(&matcher(pattern), CWJ), None);
    }

    #[test]
    fn later_release_of_declared_dictionary_returns_no_mismatch_notice() {
        let pattern =
            "analyzer: { family: \"vibrato\", resource: \"unidic-cwj\" }\np := [text=猫].\n";
        assert_eq!(
            binding_mismatch(&matcher(pattern), "/d/unidic-cwj-209901.dic.zst"),
            None
        );
    }

    #[test]
    fn a_declared_set_covers_every_dictionary_in_it() {
        let pattern = "analyzer: { family: \"vibrato\", resource: \"unidic-cwj\" }\n\
                   analyzer: { family: \"vibrato\", resource: \"unidic-csj\" }\n\
                   p := [text=猫].\n";
        let compiled = matcher(pattern);
        assert_eq!(binding_mismatch(&compiled, CWJ), None);
        assert_eq!(binding_mismatch(&compiled, CSJ), None);
        let notice = binding_mismatch(&compiled, EDO).expect("edo is outside the declared set");
        assert!(notice.contains("unidic-kinsei-edo-202512"), "{notice}");
        assert!(notice.contains("unidic-kinsei-edo"), "{notice}");
    }

    #[test]
    fn a_historical_variant_is_reported_against_a_modern_catalog() {
        let pattern =
            "analyzer: { family: \"vibrato\", resource: \"unidic-cwj\" }\np := [text=猫].\n";
        let notice = binding_mismatch(&matcher(pattern), EDO).expect("a mismatch is reported");
        assert!(notice.contains("matching results may differ"), "{notice}");
    }
}
