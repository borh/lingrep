//! Discovers the repository's pattern catalogs for shared test and campaign inventories.

use std::path::{Path, PathBuf};

/// Returns the workspace root directory.
pub fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("lingrep-core must have a parent directory")
        .to_path_buf()
}

pub const CATALOG_PIN_HINT: &str = "A per-catalog pin. After a reviewed change to a catalog under \
     patterns/ or to the matcher, regenerate every such pin with `just repin-catalogs`.";

/// Returns sorted paths to all `.lx` files in the workspace, excluding dot-directories, `target`, and `node_modules`.
///
/// Walks the filesystem without requiring `.git`, so untracked `.lx` files are included.
pub fn tracked_catalogs() -> Vec<PathBuf> {
    let root = repository_root();
    let mut catalogs = Vec::new();

    let mut directories = vec![root.clone()];
    while let Some(directory) = directories.pop() {
        let entries = std::fs::read_dir(&directory).unwrap_or_else(|error| {
            #[expect(
                clippy::panic,
                reason = "catalog scanning requires a readable source tree"
            )]
            {
                panic!("{} must be readable: {error}", directory.display())
            }
        });
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                // Skip dot-directories (`.direnv`, `.git`, `.worktrees`), build output, and third-party packages.
                let skipped =
                    name.starts_with('.') || matches!(name.as_ref(), "target" | "node_modules");
                if !skipped {
                    directories.push(path);
                }
            } else if path.extension().is_some_and(|extension| extension == "lx") {
                catalogs.push(path);
            }
        }
    }

    catalogs.sort();
    catalogs
}

/// Every tracked catalog as a `(repository-relative path, source)` pair, in
/// sorted path order.
pub fn tracked_catalog_sources() -> Vec<(String, String)> {
    let root = repository_root();
    tracked_catalogs()
        .into_iter()
        .map(|catalog| {
            let name = catalog
                .strip_prefix(&root)
                .unwrap_or(&catalog)
                .to_string_lossy()
                .into_owned();
            let source = std::fs::read_to_string(&catalog).unwrap_or_else(|error| {
                #[expect(
                    clippy::panic,
                    reason = "catalog names came from read_dir, so they must load"
                )]
                {
                    panic!("{name} must be readable: {error}")
                }
            });
            (name, source)
        })
        .collect()
}

/// Role of a catalog in the performance campaign suite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardrailRole {
    /// Measured with paired blocks under tier rules and included in the equal-weight aggregate.
    Substantive,
    /// Decode and publication floor and smoke case; excluded from broad-effectiveness claims.
    Floor,
}

/// Runtime mechanism tag used by performance campaigns to select affected catalogs.
///
/// Tags with static source indicators are cross-checked by
/// `every_pattern_catalog_has_a_pinned_guardrail_role`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuntimeRegime {
    /// Uses `preceded_by`, `followed_by`, or their negations.
    Lookaround,
    /// Declares named capture groups.
    Capture,
    /// Projects `key:` through a capture.
    CaptureKeyedPublication,
    /// Projects `key:` from bare attributes on a statically width-one match.
    AttributeKeyedPublication,
    /// Uses `same_as` capture equality.
    SameAs,
    /// Declares a dependency `where` clause.
    Relations,
    /// Enumerates enhanced dependency graph-node and named-edge assignments.
    EnhancedRelations,
    SpanPaths,
    /// Uses expression-level `&` intersection.
    Intersection,
    /// Uses bounded repetition `{n,m}`.
    BoundedRepeat,
    /// Uses `~` or `!~` regex predicates.
    RegexPredicate,
    /// Emits matches on nearly every token.
    PublicationVolume,
    /// Declares a `policy ... end` block.
    PolicyProgram,
    /// Declares a `transform:` list that rewrites matched record spans.
    RecordTransform,
    /// Exercises decode and publication with minimal matching.
    DecodeFloor,
}

/// Token schema bound to a catalog during a performance campaign.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CampaignBinding {
    /// `TokenSchema::unidic_morphology()`.
    UnidicMorphology,
    /// CoNLL-U schema for catalogs with dependency predicates.
    ConlluSyntax,
}

/// Stratified performance-suite entry for a tracked catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogDescriptor {
    /// Workspace-relative path used as the key for per-catalog pins.
    pub path: &'static str,
    /// Campaign role (`Substantive` or `Floor`).
    pub role: GuardrailRole,
    /// Schema family bound to this catalog in campaigns.
    pub binding: CampaignBinding,
    /// Runtime mechanisms exercised by this catalog; campaigns select catalogs by set intersection.
    pub regimes: &'static [RuntimeRegime],
    /// Human-readable summary for campaign scoping; not a machine selector (see [`RuntimeRegime`]).
    pub description: &'static str,
}

impl CatalogDescriptor {
    /// Returns `true` if `self.regimes` intersects `regimes`.
    #[must_use]
    pub fn affected_by(&self, regimes: &[RuntimeRegime]) -> bool {
        self.regimes.iter().any(|regime| regimes.contains(regime))
    }
}

/// Returns the stratified performance suite in sorted path order; see [`docs/PERFORMANCE_REQUIREMENTS.md`](../../../../docs/PERFORMANCE_REQUIREMENTS.md).
pub fn catalog_campaign_descriptors() -> Vec<CatalogDescriptor> {
    use GuardrailRole::{Floor, Substantive};
    use RuntimeRegime::{
        AttributeKeyedPublication, BoundedRepeat, Capture, CaptureKeyedPublication, DecodeFloor,
        EnhancedRelations, Intersection, Lookaround, PolicyProgram, PublicationVolume,
        RecordTransform, RegexPredicate, Relations, SameAs, SpanPaths,
    };

    [
        (
            "patterns/argument-structure/double-wo-dependency.lx",
            Substantive,
            &[Relations, Capture, BoundedRepeat][..],
            "head-sharing dependency successor to double-wo's candidate set",
        ),
        (
            "patterns/argument-structure/double-wo.lx",
            Substantive,
            &[Lookaround, Intersection, BoundedRepeat][..],
            "dense lookaround/assertion sweeps and intersections",
        ),
        (
            "patterns/argument-structure/japanese-word-order.lx",
            Substantive,
            &[Relations, Capture, CaptureKeyedPublication][..],
            "preverbal argument order by Japanese case particle",
        ),
        (
            "patterns/argument-structure/object-realization.lx",
            Substantive,
            &[Relations, Capture, CaptureKeyedPublication][..],
            "anonymous direct-object existence and dependent-class predicates over CoNLL-U input",
        ),
        (
            "patterns/argument-structure/passive-agent-dependency.lx",
            Substantive,
            &[Relations, Capture, CaptureKeyedPublication][..],
            "passive subjects and co-governed agent candidates over CoNLL-U input",
        ),
        (
            "patterns/argument-structure/passive-oblique-realization.lx",
            Substantive,
            &[Relations, Capture, CaptureKeyedPublication][..],
            "passive-marker evidence with plural oblique assignments and an absent population",
        ),
        (
            "patterns/argument-structure/valency.lx",
            Substantive,
            &[Relations, Capture, CaptureKeyedPublication][..],
            "positive argument-frame inventories over CoNLL-U input",
        ),
        (
            "patterns/argument-structure/wo-predicate-dependency.lx",
            Substantive,
            &[
                SpanPaths,
                Relations,
                Capture,
                CaptureKeyedPublication,
                BoundedRepeat,
                RegexPredicate,
            ][..],
            "the ヲ格 relation by linear context, token dependency, and bunsetsu attachment",
        ),
        (
            "patterns/constructions/collexemes.lx",
            Substantive,
            &[
                Lookaround,
                Capture,
                CaptureKeyedPublication,
                RegexPredicate,
                BoundedRepeat,
            ][..],
            "lookaround with capture-keyed publication",
        ),
        (
            "patterns/constructions/construction-alternations.lx",
            Substantive,
            &[
                PolicyProgram,
                Capture,
                CaptureKeyedPublication,
                RegexPredicate,
            ][..],
            "policy resolution under a metadata partition, and derived groups",
        ),
        (
            "patterns/constructions/correlative-concord.lx",
            Substantive,
            &[Lookaround][..],
            "rare-anchor unbounded gaps and sparse lookaround",
        ),
        (
            "patterns/constructions/english-relative-clauses.lx",
            Substantive,
            &[EnhancedRelations, Relations, Capture, CaptureKeyedPublication][..],
            "overt relative words and enhanced antecedent roles",
        ),
        (
            "patterns/constructions/reduplication.lx",
            Substantive,
            &[SameAs, Capture][..],
            "capture history and bounded `same_as` execution",
        ),
        (
            "patterns/dependency-structure/basic-dependencies.lx",
            Substantive,
            &[Relations, Capture][..],
            "dependency edge constraints between captures over CoNLL-U input",
        ),
        (
            "patterns/dependency-structure/enhanced-arguments.lx",
            Substantive,
            &[
                EnhancedRelations,
                Relations,
                Capture,
                CaptureKeyedPublication,
            ][..],
            "assignment-preserving enhanced graph queries, including empty nodes and named edges",
        ),
        (
            "patterns/dependency-structure/enhanced-consistency.lx",
            Substantive,
            &[
                EnhancedRelations,
                Relations,
                Capture,
                CaptureKeyedPublication,
            ][..],
            "basic-to-enhanced endpoint preservation and representation-class candidates",
        ),
        (
            "patterns/dependency-structure/enhanced-propagation.lx",
            Substantive,
            &[
                EnhancedRelations,
                Relations,
                Capture,
                CaptureKeyedPublication,
            ][..],
            "fixed enhanced-graph motifs for coordination, control, relatives, and gapping",
        ),
        (
            "patterns/dependency-structure/nonprojectivity.lx",
            Substantive,
            &[Relations, Capture, CaptureKeyedPublication][..],
            "four-endpoint crossing-edge queries over CoNLL-U input",
        ),
        (
            "patterns/dependency-structure/subtree-profiles.lx",
            Substantive,
            &[Relations, Capture, CaptureKeyedPublication][..],
            "three-node fork and chain profiles over CoNLL-U input",
        ),
        (
            "patterns/diagnostics/bounded-counting.lx",
            Substantive,
            &[BoundedRepeat][..],
            "bounded-repeat expansion and larger regular NFAs",
        ),
        (
            "patterns/diagnostics/smoke-test.lx",
            Floor,
            &[DecodeFloor][..],
            "decode and publication floor; correctness smoke case",
        ),
        (
            "patterns/discourse/comment-register.lx",
            Substantive,
            &[
                Relations,
                Lookaround,
                Capture,
                CaptureKeyedPublication,
                RegexPredicate,
                BoundedRepeat,
            ][..],
            "English register word sketches over CoNLL-U dependency edges",
        ),
        (
            "patterns/discourse/sentence-final-experimental.lx",
            Substantive,
            &[Lookaround, PolicyProgram][..],
            "large definition/reference catalog and sentence-boundary policy",
        ),
        (
            "patterns/discourse/sentence-final-expressions.lx",
            Substantive,
            &[Capture, RegexPredicate][..],
            "sentence-final expression probes, captures, and regex predicates",
        ),
        (
            "patterns/discourse/sentence-final.lx",
            Substantive,
            &[Lookaround, PolicyProgram][..],
            "compact lingrep-web sentence-final catalog with category grouping",
        ),
        (
            "patterns/lexicon/content-words.lx",
            Substantive,
            &[AttributeKeyedPublication][..],
            "portable UPOS predicates and attribute-keyed publication",
        ),
        (
            "patterns/lexicon/ngrams.lx",
            Substantive,
            &[
                PublicationVolume,
                AttributeKeyedPublication,
                Capture,
                CaptureKeyedPublication,
            ][..],
            "overlapping one-to-five-token windows with keyed publication",
        ),
        (
            "patterns/lexicon/noun-particle-verb.lx",
            Substantive,
            &[
                RecordTransform,
                Relations,
                Lookaround,
                Capture,
                CaptureKeyedPublication,
            ][..],
            "noun-particle-verb collocations with a capture-scoped verb normalization",
        ),
        (
            "patterns/lexicon/pos-distributions.lx",
            Substantive,
            &[PublicationVolume, AttributeKeyedPublication][..],
            "any-token publication volume: the record-stream amplifier",
        ),
        (
            "patterns/lexicon/sketch-grammar.lx",
            Substantive,
            &[Capture, CaptureKeyedPublication, BoundedRepeat][..],
            "capture-key publication and mixed repetition",
        ),
        (
            "patterns/phrase-structure/npcmj-constructions.lx",
            Substantive,
            &[SpanPaths, Capture, CaptureKeyedPublication][..],
            "NPCMJ phrase spans by function, empty category and content head",
        ),
        (
            "patterns/processing/english-agreement.lx",
            Substantive,
            &[Relations, Capture, CaptureKeyedPublication][..],
            "finite verbs and auxiliaries with case-marked nominal interveners",
        ),
        (
            "patterns/processing/reading-predictors.lx",
            Substantive,
            &[SpanPaths, Relations, Capture, CaptureKeyedPublication, AttributeKeyedPublication, RegexPredicate, BoundedRepeat][..],
            "orthographic predictors, bunsetsu spans and ordered case-marked adnominal clause candidates",
        ),
    ]
    .into_iter()
    .map(|(path, role, regimes, description)| CatalogDescriptor {
        path,
        role,
        binding: if regimes.contains(&Relations) || regimes.contains(&SpanPaths) {
            CampaignBinding::ConlluSyntax
        } else {
            CampaignBinding::UnidicMorphology
        },
        regimes,
        description,
    })
    .collect()
}
