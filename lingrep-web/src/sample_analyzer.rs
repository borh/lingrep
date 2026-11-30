use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

#[cfg(unix)]
use lingrep_cli_common::external_analyzer::ExternalPlan;
use lingrep_core::{
    analysis::{
        AnalyzerDescriptor, AnalyzerPlan, AnalyzerSession, ExtractionProfile, InputUnitId,
        NormalizationPolicy, SegmentationMode, SudachiConfig, SudachiEdition, SudachiPlan,
        SudachiResources, SudachiSplit, TextUnit, TextUnitKind, VibratoPlan,
    },
    execution::CancellationFlag,
    token_match::{BoundProjection, BoundTokenSentence, TokenSchema},
};

#[cfg(unix)]
use lingrep_core::execution::{
    ExecutionLimits, ExternalAdapterCancellation, ExternalAnalyzerSession,
};

use crate::sample::{
    ClaimBudget, SampleAnalysis, SampleReport, SampleVerification, analyze_live_sample,
    compile_sample,
};

const INPUT_BYTES: usize = 64 * 1024;
const RESIDENT_BYTES: usize = 8 * 1024 * 1024;
const RUN_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct SampleMode {
    profile: ExtractionProfile,
    segmentation: SegmentationMode,
    normalization: NormalizationPolicy,
}

impl SampleMode {
    fn recorded(record: &lingrep_corpus::AnalyzerRecord) -> Option<Self> {
        Some(Self {
            profile: match record.profile.as_str() {
                "morphology" => ExtractionProfile::Morphology,
                "tokenize" => ExtractionProfile::Tokenize,
                "syntax" => ExtractionProfile::Syntax,
                _ => return None,
            },
            segmentation: match record.segmentation.as_str() {
                "input" => SegmentationMode::Input,
                "analyzer" => SegmentationMode::Analyzer,
                _ => return None,
            },
            normalization: match record.normalization.as_str() {
                "none" => NormalizationPolicy::None,
                "nfc" => NormalizationPolicy::Nfc,
                _ => return None,
            },
        })
    }
}

pub(crate) enum SampleAnalyzerSource {
    External(PathBuf),
    Sudachi {
        dictionary: PathBuf,
        resources: Option<PathBuf>,
        split: SudachiSplit,
    },
}

#[derive(Default)]
pub(crate) struct SampleAnalyzers {
    configured: Vec<ConfiguredAnalyzer>,
    worker: SampleWorker,
}

struct ConfiguredAnalyzer {
    source: SampleAnalyzerSource,
    default: Arc<LiveSampleAnalyzer>,
    variants: Mutex<HashMap<SampleMode, Option<Arc<LiveSampleAnalyzer>>>>,
}

impl ConfiguredAnalyzer {
    fn at_mode(&self, mode: SampleMode) -> Option<Arc<LiveSampleAnalyzer>> {
        if SampleMode::recorded(&self.default.record) == Some(mode) {
            return Some(Arc::clone(&self.default));
        }
        self.variants
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(mode)
            .or_insert_with(|| {
                self.source
                    .load(mode, Arc::clone(&self.default.worker))
                    .ok()
                    .map(Arc::new)
            })
            .clone()
    }
}

type SampleWorker = Arc<tokio::sync::Mutex<Option<Worker>>>;

impl SampleAnalyzers {
    pub(crate) fn load(
        sources: Vec<SampleAnalyzerSource>,
        normalization: NormalizationPolicy,
    ) -> Result<Self, String> {
        let worker = SampleWorker::default();
        let mode = SampleMode {
            profile: ExtractionProfile::Morphology,
            segmentation: SegmentationMode::Input,
            normalization,
        };
        let mut configured = Vec::new();
        for source in sources {
            let analyzer = source.load(mode, Arc::clone(&worker))?;
            configured.push(ConfiguredAnalyzer {
                source,
                default: Arc::new(analyzer),
                variants: Mutex::new(HashMap::new()),
            });
        }
        Ok(Self { configured, worker })
    }

    pub(crate) fn default_at(&self, index: usize) -> Option<Arc<LiveSampleAnalyzer>> {
        self.configured
            .get(index)
            .map(|entry| Arc::clone(&entry.default))
    }

    pub(crate) fn diagnostic(
        &self,
        corpus: &lingrep_corpus::AnalyzerRecord,
    ) -> Option<Vec<&'static str>> {
        let mode = SampleMode::recorded(corpus);
        self.configured
            .iter()
            .map(|entry| {
                let variants = entry
                    .variants
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let analyzer = mode
                    .and_then(|mode| variants.get(&mode))
                    .and_then(Option::as_ref)
                    .unwrap_or(&entry.default);
                (
                    analyzer.record.family != corpus.family,
                    corpus.differing_settings(&analyzer.record),
                )
            })
            .min_by_key(|(family_differs, differences)| (*family_differs, differences.len()))
            .map(|(_, differences)| differences)
    }

    pub(crate) fn matching(
        &self,
        corpus: &lingrep_corpus::AnalyzerRecord,
        claims_only: bool,
    ) -> Option<Arc<LiveSampleAnalyzer>> {
        let matches = |analyzer: &Arc<LiveSampleAnalyzer>| {
            analyzer.record.semantic_identity == corpus.semantic_identity
        };
        let mut mode = SampleMode::recorded(corpus)?;
        let entry = self
            .configured
            .iter()
            .find(|entry| matches(&entry.default))
            .or_else(|| {
                self.configured
                    .iter()
                    .filter(|entry| entry.default.record.family == corpus.family)
                    .find(|entry| entry.at_mode(mode).as_ref().is_some_and(matches))
            })?;
        if claims_only {
            mode.segmentation = SegmentationMode::Input;
        }
        entry.at_mode(mode)
    }

    pub(crate) fn matching_vibrato(
        &self,
        plan: &VibratoPlan,
        fingerprint: [u8; 32],
        dictionary: &Path,
        corpus: &lingrep_corpus::AnalyzerRecord,
        claims_only: bool,
    ) -> Option<Arc<LiveSampleAnalyzer>> {
        let mode = SampleMode::recorded(corpus)?;
        let matched = plan.reconfigured(
            fingerprint,
            mode.profile,
            mode.segmentation,
            mode.normalization,
        );
        let analyzer = lingrep_corpus::AnalyzerRecord::from_descriptor(matched.descriptor());
        if analyzer.semantic_identity != corpus.semantic_identity {
            return None;
        }
        let plan = if claims_only && mode.segmentation != SegmentationMode::Input {
            plan.reconfigured(
                fingerprint,
                mode.profile,
                SegmentationMode::Input,
                mode.normalization,
            )
        } else {
            matched
        };
        let name = dictionary.file_name().map_or_else(
            || format!("vibrato {}", analyzer.profile),
            |file| format!("vibrato {} · {}", analyzer.profile, file.to_string_lossy()),
        );
        LiveSampleAnalyzer::new(
            name,
            Plan::Vibrato(Box::new(plan)),
            Arc::clone(&self.worker),
        )
        .ok()
        .map(Arc::new)
    }

    pub(crate) fn choices(&self) -> Vec<(String, String)> {
        self.configured
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let value = if index == 0 {
                    "configured".to_owned()
                } else {
                    format!("configured:{}", index + 1)
                };
                let mut label = entry.default.name.clone();
                if self
                    .configured
                    .iter()
                    .filter(|other| other.default.name == entry.default.name)
                    .count()
                    > 1
                {
                    let path = entry.source.path();
                    let component = path
                        .parent()
                        .and_then(Path::file_name)
                        .or_else(|| path.file_name());
                    if let Some(component) = component {
                        label.push_str(" · ");
                        label.push_str(&component.to_string_lossy());
                    }
                }
                (value, label)
            })
            .collect()
    }
}

impl SampleAnalyzerSource {
    fn path(&self) -> &Path {
        match self {
            Self::External(path)
            | Self::Sudachi {
                dictionary: path, ..
            } => path,
        }
    }

    fn load(&self, mode: SampleMode, worker: SampleWorker) -> Result<LiveSampleAnalyzer, String> {
        match self {
            #[cfg(unix)]
            Self::External(path) => LiveSampleAnalyzer::load_external(path, mode, worker),
            #[cfg(not(unix))]
            Self::External(path) => Err(format!(
                "external sample analyzers require Unix ({})",
                path.display()
            )),
            Self::Sudachi {
                dictionary,
                resources,
                split,
            } => LiveSampleAnalyzer::load_sudachi(
                dictionary,
                resources.as_deref(),
                *split,
                mode,
                worker,
            ),
        }
    }
}

pub(crate) struct LiveSampleAnalyzer {
    pub(crate) name: String,
    pub(crate) record: lingrep_corpus::AnalyzerRecord,
    plan: Plan,
    schema: TokenSchema,
    projection: BoundProjection,
    worker: SampleWorker,
}

enum Plan {
    #[cfg(unix)]
    External(Box<ExternalPlan>),
    Sudachi(Box<SudachiPlan>),
    Vibrato(Box<VibratoPlan>),
}

struct Worker {
    identity: String,
    #[cfg(unix)]
    external: Option<ExternalAnalyzerSession>,
    cancellation: CancellationFlag,
    next_input: u64,
    sample: Option<(blake3::Hash, Vec<BoundTokenSentence>)>,
    claims: HashMap<String, BoundTokenSentence>,
}

#[derive(Debug)]
pub(crate) enum LiveSampleError {
    TimedOut,
    Failed,
}

struct CancelOnDrop(Option<CancellationFlag>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(cancel) = &self.0 {
            cancel.cancel();
        }
    }
}

impl LiveSampleAnalyzer {
    #[cfg(unix)]
    fn load_external(path: &Path, mode: SampleMode, worker: SampleWorker) -> Result<Self, String> {
        let plan = ExternalPlan::load(path, mode.profile, mode.segmentation, mode.normalization)
            .map_err(|error| error.to_string())?;
        let analyzer = lingrep_corpus::AnalyzerRecord::from_descriptor(&plan.descriptor);
        let name = if plan
            .schema
            .keys()
            .iter()
            .any(|key| key.as_str().starts_with("spacy.ginza."))
        {
            "GiNZA".to_owned()
        } else if plan
            .schema
            .keys()
            .iter()
            .any(|key| key.as_str().starts_with("spacy."))
        {
            "spaCy".to_owned()
        } else if analyzer.family == "stanza" {
            "Stanza".to_owned()
        } else {
            format!("{} {}", analyzer.family, analyzer.profile)
        };
        Self::new(name, Plan::External(Box::new(plan)), worker)
    }

    fn load_sudachi(
        dictionary: &Path,
        resources: Option<&Path>,
        split: SudachiSplit,
        mode: SampleMode,
        worker: SampleWorker,
    ) -> Result<Self, String> {
        let edition = match dictionary.file_name().and_then(std::ffi::OsStr::to_str) {
            Some("system_small.dic") => SudachiEdition::Small,
            Some("system_core.dic") => SudachiEdition::Core,
            Some("system_full.dic") => SudachiEdition::Full,
            _ => return Err("the Sudachi dictionary must be named system_small.dic, system_core.dic, or system_full.dic".to_owned()),
        };
        let resources = resources.map_or(SudachiResources::BuiltIn, SudachiResources::directory);
        let (dictionary_digest, resource_digest) =
            SudachiConfig::content_digests(dictionary, &resources)
                .map_err(|error| error.to_string())?;
        let config = SudachiConfig::new(
            dictionary,
            resources,
            dictionary_digest,
            resource_digest,
            edition,
            split,
            mode.profile,
            mode.segmentation,
            mode.normalization,
        )
        .map_err(|error| error.to_string())?;
        let plan = SudachiPlan::load(config).map_err(|error| error.to_string())?;
        Self::new(
            format!("Sudachi {split:?}"),
            Plan::Sudachi(Box::new(plan)),
            worker,
        )
    }

    fn new(name: String, plan: Plan, worker: SampleWorker) -> Result<Self, String> {
        let schema = plan.schema().clone();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .map_err(|error| error.to_string())?;
        let analyzer = lingrep_corpus::AnalyzerRecord::from_descriptor(plan.descriptor());
        Ok(Self {
            name,
            record: analyzer,
            schema,
            plan,
            projection,
            worker,
        })
    }

    pub(crate) async fn analyze(
        self: Arc<Self>,
        pattern: String,
        sample: String,
        definition: Option<String>,
        permit: tokio::sync::SemaphorePermit<'static>,
    ) -> Result<SampleReport, LiveSampleError> {
        let deadline = tokio::time::Instant::now() + RUN_TIMEOUT;
        let mut worker = tokio::time::timeout_at(deadline, Arc::clone(&self.worker).lock_owned())
            .await
            .map_err(|_| LiveSampleError::TimedOut)?;
        if worker.as_ref().is_some_and(|worker| {
            worker.cancellation.is_cancelled() || worker.identity != self.record.semantic_identity
        }) {
            *worker = None;
        }
        let active = worker.get_or_insert_with(|| self.new_worker());
        let mut cancel = CancelOnDrop(Some(active.cancellation.clone()));
        let task = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let active = worker
                .as_mut()
                .expect("the analyzer worker was initialized");
            let result = self.run(active, &pattern, &sample, definition.as_deref());
            if result.is_err() {
                *worker = None;
            }
            result
        });
        let result = tokio::time::timeout_at(deadline, task)
            .await
            .map_err(|_| LiveSampleError::TimedOut)?
            .map_err(|_| LiveSampleError::Failed)?;
        cancel.0 = None;
        result.map_err(|error| {
            tracing::warn!(%error, "Sample analyzer failed");
            LiveSampleError::Failed
        })
    }

    fn new_worker(&self) -> Worker {
        let cancellation = CancellationFlag::new();
        Worker {
            identity: self.record.semantic_identity.clone(),
            #[cfg(unix)]
            external: self.plan.external_session(&cancellation),
            cancellation,
            next_input: 0,
            sample: None,
            claims: HashMap::new(),
        }
    }

    fn run(
        &self,
        worker: &mut Worker,
        pattern: &str,
        sample: &str,
        definition: Option<&str>,
    ) -> Result<SampleReport, String> {
        let output = match compile_sample(pattern) {
            Ok(output) => output,
            Err(error) => {
                return Ok(SampleReport {
                    analysis: SampleAnalysis::Failed(error),
                    run: None,
                });
            }
        };
        let segmentation = self.plan.descriptor().segmentation();
        let selected = |name: &str| definition.is_none_or(|definition| name == definition);
        let mut verification =
            SampleVerification::new(&output, &self.schema, &selected, ClaimBudget::REQUEST);
        let claims: Vec<_> = if segmentation == SegmentationMode::Input {
            verification
                .executable()
                .into_iter()
                .flat_map(lingrep_core::fsm::ExampleVerifier::claims)
                .take(ClaimBudget::REQUEST.claims)
                .map(|(_, _, text)| text)
                .collect()
        } else {
            Vec::new()
        };
        let (mut sudachi, mut vibrato);
        let session: &mut dyn AnalyzerSession = match &self.plan {
            Plan::Sudachi(plan) => {
                sudachi = plan.create_session();
                &mut sudachi
            }
            Plan::Vibrato(plan) => {
                vibrato = plan.create_session();
                &mut vibrato
            }
            #[cfg(unix)]
            Plan::External(_) => worker
                .external
                .as_mut()
                .ok_or("sample session is unavailable")?,
        };
        let normalization = self.plan.descriptor().normalization();
        let digest = blake3::hash(sample.as_bytes());
        if worker
            .sample
            .as_ref()
            .is_none_or(|(cached, _)| *cached != digest)
        {
            worker.sample = None;
            let lines = sample.lines().filter(|line| !line.trim().is_empty());
            let words = analyze_words(
                session,
                &mut worker.next_input,
                lines,
                &self.projection,
                normalization,
                segmentation,
            )?;
            worker.sample = Some((digest, words));
        }

        let mut bytes = 0usize;
        let retained = claims
            .iter()
            .take(ClaimBudget::REQUEST.claims)
            .take_while(|text| {
                bytes = bytes.saturating_add(text.len());
                bytes <= INPUT_BYTES
            })
            .count();
        let wanted = &claims[..retained];
        worker
            .claims
            .retain(|text, _| wanted.contains(&text.as_str()));
        let mut missing: Vec<_> = wanted
            .iter()
            .copied()
            .filter(|text| !worker.claims.contains_key(*text))
            .collect();
        missing.sort_unstable();
        missing.dedup();
        let words = analyze_words(
            session,
            &mut worker.next_input,
            missing.iter().copied(),
            &self.projection,
            normalization,
            SegmentationMode::Input,
        )?;
        worker
            .claims
            .extend(missing.into_iter().map(str::to_owned).zip(words));
        let claim_bytes = worker.claims.values().try_fold(0usize, |bytes, words| {
            bytes.checked_add(words.resident_bytes().ok()?)
        });
        if claim_bytes.is_none_or(|bytes| bytes > RESIDENT_BYTES) {
            return Err("sample examples exceed the analyzer output limit".to_owned());
        }
        let lines = worker
            .sample
            .as_ref()
            .map_or(&[][..], |(_, words)| words.as_slice());
        let claim_tokens = |text: &str| worker.claims[text].clone();
        let claims = (segmentation == SegmentationMode::Input)
            .then_some(&claim_tokens as &dyn Fn(&str) -> BoundTokenSentence);
        verification.budget.claims = retained;
        Ok(analyze_live_sample(
            &output,
            pattern,
            &self.schema,
            self.name.clone(),
            lines,
            claims,
            verification,
        ))
    }
}

impl Plan {
    fn schema(&self) -> &TokenSchema {
        match self {
            #[cfg(unix)]
            Self::External(plan) => &plan.schema,
            Self::Sudachi(plan) => plan.schema(),
            Self::Vibrato(plan) => plan.schema(),
        }
    }

    fn descriptor(&self) -> &AnalyzerDescriptor {
        match self {
            #[cfg(unix)]
            Self::External(plan) => &plan.descriptor,
            Self::Sudachi(plan) => plan.descriptor(),
            Self::Vibrato(plan) => plan.descriptor(),
        }
    }

    #[cfg(unix)]
    fn external_session(&self, cancellation: &CancellationFlag) -> Option<ExternalAnalyzerSession> {
        match self {
            #[cfg(unix)]
            Self::External(plan) => Some(plan.session(
                ExecutionLimits {
                    max_sentence_bytes: INPUT_BYTES,
                    max_stage_input_bytes: INPUT_BYTES,
                    max_tokenized_bytes: RESIDENT_BYTES,
                    ..ExecutionLimits::default()
                },
                Arc::new(|_| Ok(())),
                ExternalAdapterCancellation::from_flag(cancellation),
            )),
            Self::Sudachi(_) | Self::Vibrato(_) => None,
        }
    }
}

fn analyze_words<'a>(
    session: &mut dyn AnalyzerSession,
    next_input: &mut u64,
    texts: impl IntoIterator<Item = &'a str>,
    projection: &BoundProjection,
    normalization: NormalizationPolicy,
    segmentation: SegmentationMode,
) -> Result<Vec<BoundTokenSentence>, String> {
    let texts: Vec<_> = texts.into_iter().collect();
    let mut inputs = Vec::new();
    let kind = match segmentation {
        SegmentationMode::Input => TextUnitKind::Sentence,
        SegmentationMode::Analyzer => TextUnitKind::Segment,
    };
    for text in texts.iter().copied().filter(|text| !text.is_empty()) {
        let unit = TextUnit::admit(InputUnitId::new(*next_input), kind, text, normalization)
            .map_err(|error| format!("{error:?}"))?;
        *next_input = next_input
            .checked_add(1)
            .ok_or("sample input identifier exhausted")?;
        inputs.push(unit);
    }
    let mut outputs = if inputs.is_empty() {
        Vec::new().into_iter()
    } else {
        session
            .analyze_bounded_batch(inputs, projection)
            .map_err(|error| error.to_string())?
            .into_inputs()
            .into_vec()
            .into_iter()
    };
    let mut words = Vec::with_capacity(texts.len());
    for text in texts {
        if text.is_empty() {
            words.push(
                BoundTokenSentence::from_projected_attribute_values(projection, 0, Vec::new())
                    .map_err(|error| error.to_string())?,
            );
            continue;
        }
        let input = outputs.next().ok_or("analyzer omitted a sample input")?;
        let sentences = input.into_parts().1.into_vec();
        if kind == TextUnitKind::Sentence && sentences.len() != 1 {
            return Err("analyzer did not return one sentence per input".to_owned());
        }
        words.extend(
            sentences
                .into_iter()
                .map(lingrep_core::analysis::AnalyzedSentence::into_words),
        );
    }
    let bytes = words.iter().try_fold(0usize, |bytes, sentence| {
        bytes.checked_add(sentence.resident_bytes().ok()?)
    });
    if bytes.is_none_or(|bytes| bytes > RESIDENT_BYTES) {
        return Err("sample exceeds the analyzer output limit".to_owned());
    }
    Ok(words)
}
