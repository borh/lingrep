//! Shared CLI flags for Markdown corpus section selection and conversion-artifact recovery.
//!
//! These flags change what the Markdown reader admits and feed [`MarkdownReaderConfig::reader_tag`], so runs with different flag values produce distinct prepared-corpus identities.

use clap::Args;
use lingrep_core::corpus::{
    DEFAULT_EXCLUDED_SECTIONS, DEFAULT_SELF_LABELS, MarkdownReaderConfig, SectionPolicy,
};

/// Section selection and recovery options for the Markdown corpus dialect.
#[derive(Args, Debug, Clone, Default)]
pub struct MarkdownReaderArgs {
    /// Include only lines carrying one of these section labels. By default,
    /// every label is included; an empty list is an error.
    #[arg(
        long = "md-include-sections",
        value_name = "LIST",
        help_heading = "Markdown input",
        hide_short_help = true
    )]
    pub md_include_sections: Option<String>,
    /// Exclude lines carrying one of these section labels. Pass "" to disable
    /// exclusions.
    #[arg(
        long = "md-exclude-sections",
        value_name = "LIST",
        help_heading = "Markdown input",
        hide_short_help = true
    )]
    pub md_exclude_sections: Option<String>,
    /// Treat these heading classes as labels for the heading line only, not
    /// for the section beneath it.
    #[arg(
        long = "md-self-labels",
        value_name = "LIST",
        help_heading = "Markdown input",
        hide_short_help = true
    )]
    pub md_self_labels: Option<String>,
    /// Recover presentational HTML, `<si ...>` notation, significance asterisks
    /// before p-value comparisons, and unbalanced `:::` regions at document
    /// boundaries. CLI analysis uses strict reading unless this flag is passed;
    /// `ling serve` and `lingrep-web` always enable recovery.
    #[arg(
        long = "md-recover-conversion-artifacts",
        help_heading = "Markdown input",
        hide_short_help = true
    )]
    pub md_recover_conversion_artifacts: bool,
}

impl MarkdownReaderArgs {
    /// Resolves these flags into a [`MarkdownReaderConfig`].
    ///
    /// # Errors
    ///
    /// Returns an error if `--md-include-sections` is present and parses to an empty label set.
    pub fn resolve(&self) -> Result<MarkdownReaderConfig, String> {
        let include = match self.md_include_sections.as_deref() {
            None => None,
            Some(spec) => {
                let parsed = SectionPolicy::parse_labels(spec);
                if parsed.is_empty() {
                    return Err(
                        "--md-include-sections was given an empty list, which admits nothing; \
                         omit the flag to admit every label"
                            .to_owned(),
                    );
                }
                Some(parsed)
            }
        };
        let exclude = self.md_exclude_sections.as_deref().map_or_else(
            || SectionPolicy::parse_labels(DEFAULT_EXCLUDED_SECTIONS),
            SectionPolicy::parse_labels,
        );
        let config = MarkdownReaderConfig::with_self_labels(
            SectionPolicy::new(include, exclude),
            self.self_labels(),
        );
        Ok(if self.md_recover_conversion_artifacts {
            config.recover_conversion_artifacts()
        } else {
            config
        })
    }

    /// Returns section labels present in `--md-include-sections` or `--md-exclude-sections`
    /// that are also configured as self-labels (which apply only to headings and never match emitted sentences).
    #[must_use]
    pub fn self_label_no_ops(&self) -> Vec<String> {
        let self_labels = self.self_labels();
        let mut named =
            SectionPolicy::parse_labels(self.md_include_sections.as_deref().unwrap_or_default());
        named.append(&mut SectionPolicy::parse_labels(
            self.md_exclude_sections.as_deref().unwrap_or_default(),
        ));
        named
            .into_iter()
            .filter(|label| self_labels.contains(label))
            .collect()
    }

    /// The flags that [`Self::resolve`] turns back into `config`, each as one
    /// `--flag=value` argument.
    #[must_use]
    pub fn flags_for(config: &MarkdownReaderConfig) -> Vec<String> {
        let list = |labels: &std::collections::BTreeSet<String>| {
            labels
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(",")
        };
        let (include, exclude) = config.policy.canonical_fields();
        let mut flags = Vec::new();
        if let Some(include) = include {
            flags.push(format!("--md-include-sections={}", list(include)));
        }
        flags.push(format!("--md-exclude-sections={}", list(exclude)));
        flags.push(format!("--md-self-labels={}", list(&config.self_labels)));
        if config.recovers_conversion_artifacts() {
            flags.push("--md-recover-conversion-artifacts".to_owned());
        }
        flags
    }

    fn self_labels(&self) -> std::collections::BTreeSet<String> {
        self.md_self_labels.as_deref().map_or_else(
            || SectionPolicy::parse_labels(DEFAULT_SELF_LABELS),
            SectionPolicy::parse_labels,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use clap::Parser;

    use super::*;

    #[derive(Parser)]
    struct Harness {
        #[command(flatten)]
        markdown: MarkdownReaderArgs,
    }

    fn parse(arguments: &[&str]) -> MarkdownReaderArgs {
        let mut full = vec!["x"];
        full.extend_from_slice(arguments);
        Harness::try_parse_from(full)
            .expect("arguments parse")
            .markdown
    }

    fn labels(spec: &str) -> BTreeSet<String> {
        SectionPolicy::parse_labels(spec)
    }

    #[test]
    fn flags_for_a_configuration_resolve_to_that_configuration() {
        for arguments in [
            &[][..],
            &["--md-exclude-sections", "", "--md-self-labels", ""],
            &[
                "--md-include-sections",
                "body,abstract",
                "--md-exclude-sections",
                "notes",
            ],
            &[
                "--md-self-labels",
                "title",
                "--md-recover-conversion-artifacts",
            ],
        ] {
            let config = parse(arguments).resolve().expect("arguments resolve");
            let flags = MarkdownReaderArgs::flags_for(&config);
            let flags = flags.iter().map(String::as_str).collect::<Vec<_>>();
            assert_eq!(parse(&flags).resolve().as_ref(), Ok(&config), "{flags:?}");
        }
    }

    #[test]
    fn an_empty_include_list_is_rejected() {
        let error = parse(&["--md-include-sections", ""])
            .resolve()
            .expect_err("expected an error");
        assert!(error.contains("--md-include-sections"), "{error}");
        assert!(error.contains("admits nothing"), "{error}");
    }

    #[test]
    fn an_empty_exclude_list_disables_exclusion() {
        let config = parse(&["--md-exclude-sections", ""])
            .resolve()
            .expect("resolves");
        assert!(config.policy.admits(&labels("references")));
    }

    #[test]
    fn omitting_the_flags_reproduces_the_default_policy() {
        assert_eq!(
            parse(&[]).resolve().expect("resolves"),
            MarkdownReaderConfig::new(SectionPolicy::default())
        );
    }

    #[test]
    fn an_include_list_admits_only_its_labels() {
        let config = parse(&["--md-include-sections", "methods,results"])
            .resolve()
            .expect("resolves");
        assert!(config.policy.admits(&labels("methods")));
        assert!(!config.policy.admits(&labels("discussion")));
    }

    #[test]
    fn self_label_no_ops_follow_the_effective_self_label_set() {
        for (case, arguments, expected) in [
            (
                "default self-label on include list",
                &["--md-include-sections", "title"][..],
                vec!["title".to_owned()],
            ),
            (
                "default self-label on exclude list",
                &["--md-exclude-sections", "title"][..],
                vec!["title".to_owned()],
            ),
            (
                "ordinary section label",
                &["--md-exclude-sections", "references"][..],
                vec![],
            ),
            (
                "redeclared empty self-label set",
                &["--md-exclude-sections", "title", "--md-self-labels", ""][..],
                vec![],
            ),
        ] {
            assert_eq!(
                parse(arguments).self_label_no_ops(),
                expected,
                "case: {case}"
            );
        }
    }

    #[test]
    fn recovery_is_off_by_default_and_enabled_by_flag() {
        assert_eq!(
            parse(&[]).resolve().expect("resolves"),
            MarkdownReaderConfig::new(SectionPolicy::default())
        );
        assert_eq!(
            parse(&["--md-recover-conversion-artifacts"])
                .resolve()
                .expect("resolves"),
            MarkdownReaderConfig::new(SectionPolicy::default()).recover_conversion_artifacts()
        );
    }

    #[test]
    fn differing_flags_select_differing_reader_tags() {
        let default = parse(&[]).resolve().expect("resolves").reader_tag();
        for arguments in [
            vec!["--md-exclude-sections", ""],
            vec!["--md-include-sections", "methods"],
            vec!["--md-self-labels", ""],
            vec!["--md-recover-conversion-artifacts"],
        ] {
            assert_ne!(
                parse(&arguments).resolve().expect("resolves").reader_tag(),
                default,
                "{arguments:?} did not change the reader tag"
            );
        }
    }
}
