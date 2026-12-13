use std::collections::BTreeMap;
use std::io::{self, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use compact_str::CompactString;

pub(crate) use lingrep_core::fsm::catalog_fingerprint;
use lingrep_core::fsm::policy_program::Overlaps;
use lingrep_core::fsm::{
    CompileLimits, CompileOutput, CompiledCatalog, Inspection, NearQuery, PatternSource,
    WordVectors, catalog_fingerprint_with_vectors, compile_catalog_for_inspection,
    normalize_inline_pattern,
};
use lingrep_corpus::word_vectors::VectorTable;
use tree_sitter::{Node, Parser};
use tree_sitter_lingrep::LANGUAGE;

use crate::error::CliError;
use crate::word_vectors::LoadedVectors;

/// Names the word-vector file for `near` tests when `--vectors` is absent.
pub(crate) const VECTORS_PATH_ENV: &str = "LINGREP_VECTORS_PATH";

pub(crate) enum CatalogInput {
    File(PathBuf),
    Inline(String),
    /// A complete catalog's text, which may publish several patterns.
    Question {
        text: String,
        pattern: Option<String>,
        vectors: Option<blake3::Hash>,
    },
}

pub(crate) struct CatalogSource {
    pub(crate) name: String,
    pub(crate) text: String,
}

pub(crate) struct LoadedCatalog {
    pub(crate) source: CatalogSource,
    pub(crate) output: CompileOutput,
    pub(crate) fingerprint: String,
    /// The word-vector file used for `near` tests; absent when the catalog has no such tests.
    pub(crate) vectors: Option<LoadedVectors>,
    /// Whether the catalog is a `--patterns` file and not an inline pattern.
    pub(crate) authored_file: bool,
}

pub(crate) struct AuthoredDefinition {
    pub(crate) name: String,
    pub(crate) catalog_ordinal: u64,
    pub(crate) body: AuthoredDefinitionBody,
    pub(crate) metadata: serde_json::Value,
    pub(crate) source_file: String,
    pub(crate) source_span: Range<u64>,
}

pub(crate) enum AuthoredDefinitionBody {
    Pattern { expression: String },
    Lexicon { by: Vec<String>, member_count: u64 },
}

pub(crate) fn load_and_compile(input: &CatalogInput) -> Result<LoadedCatalog, CliError> {
    load_and_compile_with_vectors(input, None, Overlaps::Catalog)
}

/// [`load_and_compile`] with `vectors` resolving the catalog's `near` tests.
/// Without it, the file [`VECTORS_PATH_ENV`] names is used.
pub(crate) fn load_and_compile_with_vectors(
    input: &CatalogInput,
    vectors: Option<&Path>,
    overlaps: Overlaps,
) -> Result<LoadedCatalog, CliError> {
    load_for_inspection(input, vectors, overlaps, Inspection::default())
}
pub(crate) fn load_for_inspection(
    input: &CatalogInput,
    vectors: Option<&Path>,
    overlaps: Overlaps,
    inspection: Inspection,
) -> Result<LoadedCatalog, CliError> {
    let source = load(input)?;
    let table = vectors_path(vectors)
        .map(|path| VectorTable::open(&path))
        .transpose()?;
    let selection = if let CatalogInput::Question {
        pattern, vectors, ..
    } = input
    {
        if let Some(expected) = vectors {
            let actual = table.as_ref().map(VectorTable::digest);
            if actual != Some(*expected) {
                let actual = actual.map_or_else(|| "no table".to_owned(), |hash| hash.to_string());
                return Err(CliError::InvalidArgs(format!(
                    "`vectors_blake3` pins {expected}, but LINGREP_VECTORS_PATH resolved {actual}"
                )));
            }
        }
        pattern.as_deref()
    } else {
        None
    };
    compile_selected(
        source,
        table.as_ref(),
        matches!(input, CatalogInput::File(_)),
        selection,
        overlaps,
        inspection,
    )
}

pub(crate) fn question_uses_vectors(
    text: &str,
    pattern: Option<&str>,
    overlaps: Overlaps,
) -> Result<bool, CliError> {
    let output = compile_publication(
        PatternSource::named("inline.lx", text),
        pattern,
        overlaps,
        Some(&QuestionPreflightVectors),
        Inspection::default(),
    )
    .map_err(|error| CliError::CatalogCompile {
        error,
        source_text: text.to_owned(),
    })?;
    Ok(!output.matcher.near_tests().is_empty())
}

struct QuestionPreflightVectors;

impl WordVectors for QuestionPreflightVectors {
    fn similar_values(
        &self,
        queries: &[NearQuery],
    ) -> Result<Vec<Option<Arc<[CompactString]>>>, String> {
        Ok(queries
            .iter()
            .map(|query| Some(Arc::from([query.word.clone()])))
            .collect())
    }
}

/// Selects `flag` when supplied, otherwise the file named by [`VECTORS_PATH_ENV`].
pub(crate) fn vectors_path(flag: Option<&Path>) -> Option<PathBuf> {
    flag.map(Path::to_owned).or_else(|| {
        std::env::var_os(VECTORS_PATH_ENV)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    })
}

pub(crate) fn compile(
    source: CatalogSource,
    table: Option<&VectorTable>,
    authored_file: bool,
) -> Result<LoadedCatalog, CliError> {
    compile_selected(
        source,
        table,
        authored_file,
        None,
        Overlaps::Catalog,
        Inspection::default(),
    )
}

fn compile_selected(
    source: CatalogSource,
    table: Option<&VectorTable>,
    authored_file: bool,
    selection: Option<&str>,
    overlaps: Overlaps,
    inspection: Inspection,
) -> Result<LoadedCatalog, CliError> {
    let output = compile_publication(
        PatternSource::named(&source.name, &source.text),
        selection,
        overlaps,
        table.map(|table| table as &dyn WordVectors),
        inspection,
    )
    .map_err(|error| CliError::CatalogCompile {
        error,
        source_text: source.text.clone(),
    })?;
    let (fingerprint, vectors) = match table {
        Some(table) if !output.matcher.near_tests().is_empty() => (
            catalog_fingerprint_with_vectors(&source.text, &table.digest()),
            Some(LoadedVectors {
                path: table.path().to_owned(),
                provenance: table.provenance().cloned(),
                blake3: table.digest(),
            }),
        ),
        _ => (catalog_fingerprint(&source.text), None),
    };
    Ok(LoadedCatalog {
        source,
        output,
        fingerprint,
        vectors,
        authored_file,
    })
}

fn compile_publication(
    source: PatternSource<'_>,
    selection: Option<&str>,
    overlaps: Overlaps,
    vectors: Option<&dyn WordVectors>,
    inspection: Inspection,
) -> Result<CompileOutput, lingrep_core::fsm::CompileError> {
    let mut output = compile_catalog_for_inspection(
        source,
        CompileLimits::default(),
        selection.filter(|_| overlaps != Overlaps::Longest),
        vectors,
        inspection,
    )?;
    if let Some(name) = selection {
        output.select_publication(name)?;
    }
    Ok(output)
}

pub(crate) fn load(input: &CatalogInput) -> Result<CatalogSource, CliError> {
    match input {
        CatalogInput::File(path) if path == Path::new("-") => {
            let limit = CompileLimits::default().max_source_bytes();
            let text = io::read_to_string(io::stdin().lock().take(limit as u64 + 1)).map_err(
                |source| CliError::InputIo {
                    path: path.clone(),
                    source,
                },
            )?;
            Ok(CatalogSource {
                name: "<stdin>".into(),
                text,
            })
        }
        CatalogInput::File(path) => lingrep_core::text_input::read_utf8_file(path)
            .map(|text| CatalogSource {
                name: path.display().to_string(),
                text,
            })
            .map_err(|source| CliError::InputIo {
                path: path.clone(),
                source,
            }),
        CatalogInput::Inline(pattern) => {
            let text = normalize_inline_pattern(pattern);
            validate_inline_catalog_shape(&text)?;
            Ok(CatalogSource {
                name: "inline.lx".into(),
                text,
            })
        }
        CatalogInput::Question { text, .. } => Ok(CatalogSource {
            name: "inline.lx".into(),
            text: text.clone(),
        }),
    }
}

fn validate_inline_catalog_shape(source: &str) -> Result<(), CliError> {
    let mut parser = Parser::new();
    parser
        .set_language(&LANGUAGE.into())
        .map_err(|error| CliError::InlineCatalogShape(error.to_string()))?;
    let parser_text = source.replace('\r', "\n");
    let tree = parser.parse(&parser_text, None).ok_or_else(|| {
        CliError::InlineCatalogShape("failed to parse inline lingrep patterns".into())
    })?;
    if tree.root_node().has_error() {
        return Ok(());
    }

    let root = tree.root_node();
    let mut cursor = root.walk();
    if root.named_children(&mut cursor).any(|node| {
        node.kind() == "pattern_definition"
            && node
                .child_by_field_name("kind")
                .and_then(|kind| parser_text.get(kind.byte_range()))
                != Some("fragment")
    }) {
        Ok(())
    } else {
        Err(CliError::InlineCatalogShape(
            "--pattern requires at least one public definition".into(),
        ))
    }
}

impl LoadedCatalog {
    pub(crate) fn authored_definitions(&self) -> Result<Vec<AuthoredDefinition>, CliError> {
        let matcher = &self.output.matcher;
        let mut parser = Parser::new();
        parser
            .set_language(&LANGUAGE.into())
            .map_err(|error| CliError::PatternParse(error.to_string()))?;
        let parser_text = self.source.text.replace('\r', "\n");
        let tree = parser.parse(&parser_text, None).ok_or_else(|| {
            CliError::PatternParse("failed to parse lingrep patterns catalog".into())
        })?;
        let mut definitions =
            Vec::with_capacity(matcher.patterns().len() + matcher.lexicons().len());
        let mut stack = vec![tree.root_node()];
        while let Some(node) = stack.pop() {
            if matches!(node.kind(), "pattern_definition" | "lexicon_definition") {
                if let Some(descriptor) =
                    descriptor_from_definition(&self.source, matcher, node, definitions.len())?
                {
                    definitions.push(descriptor);
                }
                continue;
            }
            let mut cursor = node.walk();
            let children = node.named_children(&mut cursor).collect::<Vec<_>>();
            stack.extend(children.into_iter().rev());
        }
        if definitions.len() != matcher.patterns().len() + matcher.lexicons().len() {
            return Err(CliError::PatternParse(
                "compiled and authored catalog definitions differ".into(),
            ));
        }
        Ok(definitions)
    }
}

fn descriptor_from_definition(
    source: &CatalogSource,
    matcher: &CompiledCatalog,
    node: Node<'_>,
    ordinal: usize,
) -> Result<Option<AuthoredDefinition>, CliError> {
    let name_node = node
        .child_by_field_name("name")
        .ok_or_else(|| CliError::PatternParse("definition is missing its name".into()))?;
    let name = source_slice(&source.text, name_node)?.to_owned();
    let (body, metadata) = if node.kind() == "lexicon_definition" {
        let Some(lexicon) = matcher.lexicons().iter().find(|entry| entry.name() == name) else {
            return Ok(None);
        };
        (
            AuthoredDefinitionBody::Lexicon {
                by: lexicon
                    .by()
                    .iter()
                    .map(|attribute| attribute.pattern_key().to_owned())
                    .collect(),
                member_count: lexicon.member_count() as u64,
            },
            lexicon.metadata(),
        )
    } else {
        let pattern_node = node
            .child_by_field_name("pattern")
            .ok_or_else(|| CliError::PatternParse("definition is missing its expression".into()))?;
        let Some(pattern) = matcher.patterns().get(name.as_str()) else {
            return Ok(None);
        };
        (
            AuthoredDefinitionBody::Pattern {
                expression: source_slice(&source.text, pattern_node)?.to_owned(),
            },
            &pattern.metadata,
        )
    };
    let metadata = metadata
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect::<BTreeMap<_, _>>();
    Ok(Some(AuthoredDefinition {
        name,
        catalog_ordinal: ordinal as u64,
        body,
        metadata: serde_json::to_value(metadata)
            .expect("lingrep patterns metadata values are JSON-compatible"),
        source_file: source.name.clone(),
        source_span: node.start_byte() as u64..node.end_byte() as u64,
    }))
}

fn source_slice<'a>(source: &'a str, node: Node<'_>) -> Result<&'a str, CliError> {
    source.get(node.byte_range()).ok_or_else(|| {
        CliError::PatternParse("lingrep patterns source span is not valid UTF-8".into())
    })
}
