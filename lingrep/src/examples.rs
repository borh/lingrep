//! Typed command-local semantics and executable argv examples.

use lingrep_cli_common::quote_posix;
pub struct CommandExample {
    pub id: &'static str,
    pub purpose: &'static str,
    pub argv: &'static [&'static str],
    pub placeholders: &'static [ExamplePlaceholder],
}

pub struct ExamplePlaceholder {
    pub name: &'static str,
    pub description: &'static str,
}

#[derive(Clone, Copy)]
pub enum ExamplePublication {
    Published(&'static [CommandExample]),
    Omitted { reason: &'static str },
}

impl ExamplePublication {
    fn published(self) -> &'static [CommandExample] {
        match self {
            Self::Published(examples) => examples,
            Self::Omitted { .. } => &[],
        }
    }
}

pub struct CommandSemantics {
    pub command: &'static str,
    pub input_modes: &'static [&'static str],
    pub examples: ExamplePublication,
}

const PATTERNS: ExamplePlaceholder = ExamplePlaceholder {
    name: "patterns",
    description: "lingrep patterns catalog file",
};
const DICTIONARY: ExamplePlaceholder = ExamplePlaceholder {
    name: "dictionary",
    description: "Vibrato dictionary cache",
};
const ROOT: ExamplePlaceholder = ExamplePlaceholder {
    name: "root",
    description: "direct corpus root",
};
const ARTIFACT: ExamplePlaceholder = ExamplePlaceholder {
    name: "artifact",
    description: "prepared corpus artifact",
};
const ARTIFACT_OUTPUT: ExamplePlaceholder = ExamplePlaceholder {
    name: "artifact_output",
    description: "new artifact destination",
};
const MANPAGE_OUTPUT: ExamplePlaceholder = ExamplePlaceholder {
    name: "manpage_output",
    description: "new manual-page directory",
};

static ROOT_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "lingrep/check-inline",
    purpose: "Validate one inline pattern.",
    argv: &["check", "--pattern", "[]."],
    placeholders: &[],
}];
static DICTIONARY_LIST_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "dictionary/list",
    purpose: "See the available UniDic editions and their licenses.",
    argv: &["dictionary", "list"],
    placeholders: &[],
}];
static DICTIONARY_INSPECT_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "dictionary/inspect",
    purpose: "Identify the dictionary used for analysis.",
    argv: &["dictionary", "inspect", "--dict-path", "{dictionary}"],
    placeholders: &[DICTIONARY],
}];
static DICTIONARY_SEARCH_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "dictionary/search",
    purpose: "Look up stored forms of a UniDic lemma.",
    argv: &[
        "dictionary",
        "search",
        "行う",
        "--field",
        "lemma",
        "--dict-path",
        "{dictionary}",
    ],
    placeholders: &[DICTIONARY],
}];
static CHECK_EXAMPLES: &[CommandExample] = &[
    CommandExample {
        id: "check/inline-pattern",
        purpose: "Validate one inline pattern.",
        argv: &["check", "--pattern", "[]."],
        placeholders: &[],
    },
    CommandExample {
        id: "check/diagram",
        purpose: "Draw the recognition flow of an inline pattern.",
        argv: &[
            "check",
            "--pattern",
            "([upos=NOUN] | [upos=PROPN]) [upos=VERB]+.",
            "--diagram",
        ],
        placeholders: &[],
    },
];
static DOCTOR_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "doctor/explicit-inputs",
    purpose: "Probe an explicit dictionary, catalog, and prepared artifact.",
    argv: &[
        "doctor",
        "--dict-path",
        "{dictionary}",
        "--patterns",
        "{patterns}",
        "--corpus",
        "{artifact}",
    ],
    placeholders: &[DICTIONARY, PATTERNS, ARTIFACT],
}];
static FMT_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "fmt/check",
    purpose: "Check whether a pattern file is formatted.",
    argv: &["fmt", "--check", "{patterns}"],
    placeholders: &[PATTERNS],
}];
static MATCHES_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "matches/catalog-file-direct-root",
    purpose: "Search a direct corpus with a lingrep patterns catalog.",
    argv: &[
        "matches",
        "--patterns",
        "{patterns}",
        "--dict-path",
        "{dictionary}",
        "{root}",
    ],
    placeholders: &[PATTERNS, DICTIONARY, ROOT],
}];
static SUMMARIZE_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "summarize/catalog-file-direct-root",
    purpose: "Summarize matches over a direct corpus.",
    argv: &[
        "summarize",
        "--patterns",
        "{patterns}",
        "--dict-path",
        "{dictionary}",
        "{root}",
    ],
    placeholders: &[PATTERNS, DICTIONARY, ROOT],
}];
static TOKENIZE_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "tokenize/direct-root",
    purpose: "Tokenize a direct corpus.",
    argv: &["tokenize", "--dict-path", "{dictionary}", "{root}"],
    placeholders: &[DICTIONARY, ROOT],
}];
static ATTRIBUTES_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "coverage/direct-root",
    purpose: "Report per-attribute presence over a direct corpus.",
    argv: &["coverage", "--dict-path", "{dictionary}", "{root}"],
    placeholders: &[DICTIONARY, ROOT],
}];
static CORPUS_BUILD_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "corpus build/direct-root",
    purpose: "Build a prepared corpus artifact.",
    argv: &[
        "corpus",
        "build",
        "--dict-path",
        "{dictionary}",
        "--output",
        "{artifact_output}",
        "{root}",
    ],
    placeholders: &[DICTIONARY, ARTIFACT_OUTPUT, ROOT],
}];
static CORPUS_INSPECT_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "corpus inspect/prepared-artifact",
    purpose: "Inspect a prepared corpus artifact.",
    argv: &["corpus", "inspect", "{artifact}"],
    placeholders: &[ARTIFACT],
}];
static CORPUS_SOURCES_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "corpus inventory/direct-root",
    purpose: "List a direct corpus inventory.",
    argv: &["corpus", "inventory", "{root}"],
    placeholders: &[ROOT],
}];
static CORPUS_VARIANTS_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "corpus variants/source-or-artifact",
    purpose: "Report every prepared realization beside one source.",
    argv: &["corpus", "variants", "{artifact}"],
    placeholders: &[ARTIFACT],
}];
static CORPUS_DISK_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "corpus disk/root",
    purpose: "Report the apparent size of prepared artifacts and count tables in one directory.",
    argv: &["corpus", "disk", "{root}"],
    placeholders: &[ROOT],
}];
static CORPUS_PRUNE_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "corpus prune/dry-run",
    purpose: "Preview which prepared artifacts and count tables would be deleted.",
    argv: &["corpus", "prune", "{root}"],
    placeholders: &[ROOT],
}];
static DESCRIBE_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "describe/machine-capabilities",
    purpose: "Read one command capability as JSON.",
    argv: &["describe", "matches", "--json"],
    placeholders: &[],
}];
static COMPLETION_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "completions/bash",
    purpose: "Generate Bash completion.",
    argv: &["completions", "bash"],
    placeholders: &[],
}];
static MANPAGE_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "manpages/generate-all",
    purpose: "Generate every public manual page.",
    argv: &["manpages", "--output", "{manpage_output}"],
    placeholders: &[MANPAGE_OUTPUT],
}];
static SCHEMA_EXAMPLES: &[CommandExample] = &[CommandExample {
    id: "contracts/query-detail",
    purpose: "Read the complete query contract.",
    argv: &["contracts", "lingrep.query/v2", "--json"],
    placeholders: &[],
}];

const fn with_examples(
    command: &'static str,
    input_modes: &'static [&'static str],
    examples: &'static [CommandExample],
) -> CommandSemantics {
    CommandSemantics {
        command,
        input_modes,
        examples: ExamplePublication::Published(examples),
    }
}

const fn without_examples(
    command: &'static str,
    input_modes: &'static [&'static str],
    reason: &'static str,
) -> CommandSemantics {
    CommandSemantics {
        command,
        input_modes,
        examples: ExamplePublication::Omitted { reason },
    }
}

static SEMANTICS: &[CommandSemantics] = &[
    with_examples("ling", &[], ROOT_EXAMPLES),
    with_examples("doctor", &[], DOCTOR_EXAMPLES),
    with_examples("check", &[], CHECK_EXAMPLES),
    with_examples("fmt", &["file", "stdin"], FMT_EXAMPLES),
    with_examples(
        "matches",
        &["direct", "stdin", "prepared"],
        MATCHES_EXAMPLES,
    ),
    with_examples(
        "summarize",
        &["direct", "stdin", "prepared"],
        SUMMARIZE_EXAMPLES,
    ),
    without_examples("corpus", &[], "examples belong to the corpus leaf commands"),
    with_examples(
        "corpus list",
        &[],
        &[CommandExample {
            id: "corpus/list",
            purpose: "See saved corpus names and their last recorded artifacts.",
            argv: &["corpus", "list"],
            placeholders: &[],
        }],
    ),
    without_examples(
        "corpus history",
        &["prepared"],
        "requires a registered corpus name",
    ),
    with_examples("corpus build", &["direct"], CORPUS_BUILD_EXAMPLES),
    with_examples("corpus inspect", &["prepared"], CORPUS_INSPECT_EXAMPLES),
    with_examples("corpus inventory", &["direct"], CORPUS_SOURCES_EXAMPLES),
    with_examples("corpus variants", &["prepared"], CORPUS_VARIANTS_EXAMPLES),
    with_examples("corpus disk", &["prepared"], CORPUS_DISK_EXAMPLES),
    with_examples("corpus prune", &["prepared"], CORPUS_PRUNE_EXAMPLES),
    without_examples(
        "corpus name",
        &["prepared"],
        "names an artifact that `corpus build` writes first",
    ),
    without_examples(
        "corpus render",
        &["prepared"],
        "renders an artifact together with the Markdown tree it was built from",
    ),
    without_examples(
        "table",
        &["prepared"],
        "reads a count table that `summarize --write-table` writes first",
    ),
    without_examples(
        "contrast",
        &["prepared"],
        "reads a count table that `summarize --write-table` writes first",
    ),
    without_examples(
        "mine",
        &["prepared"],
        "reads a prepared corpus and writes a mining bundle",
    ),
    without_examples(
        "mine-significance",
        &["mining_bundle"],
        "requires a mining bundle with support bitmaps and labels for its units",
    ),
    without_examples(
        "question",
        &[],
        "examples belong to the question leaf commands",
    ),
    with_examples(
        "question init",
        &[],
        &[CommandExample {
            id: "question/init",
            purpose: "Write a starter saved question.",
            argv: &["question", "init"],
            placeholders: &[],
        }],
    ),
    without_examples(
        "question run",
        &["prepared"],
        "reads a saved question whose corpus `corpus build --name` names first",
    ),
    without_examples(
        "report",
        &[],
        "choose whether to build a report from a question or render saved results",
    ),
    without_examples(
        "report build",
        &["prepared"],
        "reads a question that pins a named corpus analysis",
    ),
    without_examples(
        "report render",
        &[],
        "reads a summary stream that the user produces",
    ),
    with_examples(
        "tokenize",
        &["direct", "stdin", "prepared"],
        TOKENIZE_EXAMPLES,
    ),
    with_examples(
        "coverage",
        &["direct", "stdin", "prepared"],
        ATTRIBUTES_EXAMPLES,
    ),
    #[cfg(feature = "web")]
    without_examples(
        "serve",
        &["direct", "prepared"],
        "serve runs a long-lived HTTP server, not a deterministic executable example",
    ),
    without_examples(
        "explore",
        &["direct", "prepared"],
        "interactive TUI startup is not a deterministic executable example",
    ),
    without_examples(
        "analyzer",
        &[],
        "examples belong to the analyzer leaf commands",
    ),
    with_examples(
        "analyzer packages",
        &[],
        &[CommandExample {
            id: "analyzer/packages",
            purpose: "Show the packaged GiNZA model.",
            argv: &["analyzer", "packages", "ginza"],
            placeholders: &[],
        }],
    ),
    without_examples(
        "analyzer prepare",
        &[],
        "preparation downloads Python, dependencies and models",
    ),
    without_examples(
        "diff",
        &[],
        "reads two match streams that the user produces",
    ),
    without_examples(
        "neighbors",
        &[],
        "reads a word-vector file that the user supplies",
    ),
    without_examples(
        "self",
        &[],
        "installation management commands require a release source",
    ),
    without_examples(
        "self upgrade",
        &[],
        "requires a release source and can replace the installed executable",
    ),
    without_examples(
        "dictionary",
        &[],
        "examples belong to the dictionary leaf commands",
    ),
    with_examples("dictionary list", &[], DICTIONARY_LIST_EXAMPLES),
    with_examples("dictionary inspect", &[], DICTIONARY_INSPECT_EXAMPLES),
    with_examples("dictionary search", &[], DICTIONARY_SEARCH_EXAMPLES),
    without_examples(
        "dictionary candidates",
        &["prepared"],
        "requires a match's corpus coordinates and dictionary",
    ),
    without_examples(
        "dictionary install",
        &[],
        "installing downloads a dictionary of 400 MB or more",
    ),
    with_examples("describe", &[], DESCRIBE_EXAMPLES),
    with_examples("completions", &[], COMPLETION_EXAMPLES),
    with_examples("manpages", &[], MANPAGE_EXAMPLES),
    with_examples("contracts", &[], SCHEMA_EXAMPLES),
];

#[must_use]
pub fn semantics_for(command: &str) -> Option<&'static CommandSemantics> {
    SEMANTICS.iter().find(|entry| entry.command == command)
}

#[must_use]
pub fn examples_for(command: &str) -> &'static [CommandExample] {
    semantics_for(command).map_or(&[], |entry| entry.examples.published())
}

pub fn all_examples() -> impl Iterator<Item = &'static CommandExample> {
    SEMANTICS
        .iter()
        .flat_map(|entry| entry.examples.published())
}

#[must_use]
pub fn render_posix(example: &CommandExample) -> String {
    example
        .argv
        .iter()
        .map(|token| quote_posix(token))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use clap::CommandFactory;

    use super::*;

    fn collect_public_paths(command: &clap::Command, prefix: &str, paths: &mut BTreeSet<String>) {
        for child in command
            .get_subcommands()
            .filter(|child| !child.is_hide_set() && child.get_name() != "help")
        {
            let path = if prefix.is_empty() {
                child.get_name().to_owned()
            } else {
                format!("{prefix} {}", child.get_name())
            };
            assert!(paths.insert(path.clone()), "duplicate Clap path {path}");
            collect_public_paths(child, &path, paths);
        }
    }

    #[test]
    fn semantic_paths_exactly_cover_the_public_clap_tree() {
        let mut command = crate::Cli::command();
        command.build();
        let mut parser_paths = BTreeSet::from(["ling".to_owned()]);
        collect_public_paths(&command, "", &mut parser_paths);

        let semantic_paths = SEMANTICS
            .iter()
            .map(|entry| entry.command.to_owned())
            .collect::<BTreeSet<_>>();
        assert_eq!(
            SEMANTICS.len(),
            semantic_paths.len(),
            "duplicate semantic path"
        );
        let missing_semantics = parser_paths.difference(&semantic_paths).collect::<Vec<_>>();
        let orphan_semantics = semantic_paths.difference(&parser_paths).collect::<Vec<_>>();
        assert!(
            missing_semantics.is_empty() && orphan_semantics.is_empty(),
            "missing semantics: {missing_semantics:?}; orphan semantics: {orphan_semantics:?}"
        );
    }

    #[test]
    fn examples_are_unique_and_every_omission_has_a_reason() {
        let mut ids = BTreeSet::new();
        for semantics in SEMANTICS {
            match semantics.examples {
                ExamplePublication::Published(examples) => {
                    assert!(
                        !examples.is_empty(),
                        "{} publishes no examples",
                        semantics.command
                    );
                    for example in examples {
                        assert!(
                            ids.insert(example.id),
                            "duplicate example id {}",
                            example.id
                        );
                    }
                }
                ExamplePublication::Omitted { reason } => {
                    assert!(
                        !reason.trim().is_empty(),
                        "{} has no omission reason",
                        semantics.command
                    );
                }
            }
        }
    }

    #[test]
    fn posix_rendering_quotes_only_unsafe_tokens() {
        let example = CommandExample {
            id: "test",
            purpose: "test",
            argv: &["check", "--pattern", "[].", "a'b"],
            placeholders: &[],
        };
        assert_eq!(render_posix(&example), "check --pattern '[].' 'a'\\''b'");
    }

    #[test]
    fn every_placeholder_is_declared_once_and_used() {
        for example in all_examples() {
            let used = example
                .argv
                .iter()
                .filter_map(|token| token.strip_prefix('{')?.strip_suffix('}'))
                .collect::<Vec<_>>();
            assert_eq!(used.len(), example.placeholders.len(), "{}", example.id);
            for placeholder in example.placeholders {
                assert_eq!(
                    used.iter()
                        .filter(|name| **name == placeholder.name)
                        .count(),
                    1,
                    "{}:{}",
                    example.id,
                    placeholder.name
                );
            }
        }
    }
}
