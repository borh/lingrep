use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use rayon::prelude::*;

use crate::token_match::{BoundProjection, TokenSchema};

use super::{
    AnalysisError, AnalyzerPlan, AnalyzerSession, TextUnit, ValidatedAnalysisBatch,
    analyzer::sealed,
};

/// An [`AnalyzerSession`] that analyzes bounded batches on a caller-owned
/// Rayon pool and returns results in input order.
pub struct AnalyzerLanes<'pool, P: AnalyzerPlan> {
    plan: &'pool P,
    schema: TokenSchema,
    lanes: usize,
    resident: P::Session,
    pool: &'pool rayon::ThreadPool,
}

const RUNS_PER_LANE: usize = 8;

impl<'pool, P: AnalyzerPlan> AnalyzerLanes<'pool, P> {
    /// Spreads batches from `plan` across `lanes`, clamped to at least one.
    #[must_use]
    pub fn new(plan: &'pool P, lanes: usize, pool: &'pool rayon::ThreadPool) -> Self {
        Self {
            schema: plan.schema().clone(),
            lanes: lanes.max(1),
            resident: plan.create_session(),
            plan,
            pool,
        }
    }
}

impl<P: AnalyzerPlan> sealed::Session for AnalyzerLanes<'_, P> {}

impl<P> AnalyzerSession for AnalyzerLanes<'_, P>
where
    P: AnalyzerPlan + Sync,
{
    fn schema(&self) -> &TokenSchema {
        &self.schema
    }

    fn analyze_bounded_batch(
        &mut self,
        inputs: Vec<TextUnit>,
        projection: &BoundProjection,
    ) -> Result<ValidatedAnalysisBatch, AnalysisError> {
        if self.lanes == 1 || inputs.len() < 2 {
            return self.resident.analyze_bounded_batch(inputs, projection);
        }
        let input_count = inputs.len();
        let runs = partition_by_bytes(inputs, self.lanes * RUNS_PER_LANE)
            .into_iter()
            .map(|run| Mutex::new(Some(run)))
            .collect::<Vec<_>>();
        let next_run = AtomicUsize::new(0);
        let plan = self.plan;
        let mut analyzed = self.pool.install(|| {
            (0..self.lanes.min(runs.len()))
                .into_par_iter()
                .with_max_len(1)
                .flat_map_iter(|_| {
                    let mut session = None;
                    let mut claimed = Vec::new();
                    loop {
                        let index = next_run.fetch_add(1, Ordering::Relaxed);
                        let Some(run) = runs.get(index) else {
                            break;
                        };
                        let inputs = run
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .take()
                            .expect("a run index is claimed once");
                        let analyzed = session
                            .get_or_insert_with(|| plan.create_session())
                            .analyze_bounded_batch(inputs, projection);
                        if analyzed.is_err() {
                            next_run.store(runs.len(), Ordering::Relaxed);
                        }
                        claimed.push((index, analyzed));
                    }
                    claimed
                })
                .collect::<Vec<_>>()
        });
        analyzed.sort_unstable_by_key(|(index, _)| *index);
        let mut merged = Vec::with_capacity(input_count);
        for (_, run) in analyzed {
            merged.extend(run?.into_inputs().into_vec());
        }
        // Revalidate the concatenated batch: each lane checked only its own run,
        // and strictly increasing input IDs holds only across the merged sequence.
        ValidatedAnalysisBatch::new(merged)
    }
}

/// Splits `inputs` into at most `parts` nonempty contiguous runs of roughly equal byte length.
pub(crate) fn partition_by_bytes(inputs: Vec<TextUnit>, parts: usize) -> Vec<Vec<TextUnit>> {
    debug_assert!(parts > 0, "a partition requires at least one part");
    let total = inputs.iter().map(TextUnit::len).sum::<usize>();
    let per_part = total.div_ceil(parts).max(1);
    let remaining_inputs = inputs.len();
    let mut partitioned = Vec::with_capacity(parts.min(remaining_inputs));
    let mut current = Vec::new();
    let mut current_bytes = 0_usize;
    for (index, input) in inputs.into_iter().enumerate() {
        let bytes = input.len();
        current.push(input);
        current_bytes += bytes;
        let parts_left = parts - partitioned.len();
        let inputs_left = remaining_inputs - index - 1;
        if current_bytes >= per_part && parts_left > 1 && inputs_left > 0 {
            partitioned.push(std::mem::take(&mut current));
            current_bytes = 0;
        }
    }
    if !current.is_empty() {
        partitioned.push(current);
    }
    partitioned
}

#[cfg(test)]
mod tests {
    use crate::analysis::{
        ExtractionProfile, InputUnitId, NormalizationPolicy, SegmentationMode, SudachiEdition,
        SudachiPlan, SudachiResources, SudachiSplit, TextUnitKind, VibratoPlan,
    };
    use crate::token_match::AttributeKey;

    use super::*;

    fn unit(id: u64, text: &str) -> TextUnit {
        TextUnit::admit(
            InputUnitId::new(id),
            TextUnitKind::Sentence,
            text,
            NormalizationPolicy::None,
        )
        .expect("admitted text")
    }

    fn units(texts: &[&str]) -> Vec<TextUnit> {
        texts
            .iter()
            .enumerate()
            .map(|(index, text)| unit(index as u64, text))
            .collect()
    }

    fn shapes(parts: &[Vec<TextUnit>]) -> Vec<Vec<usize>> {
        parts
            .iter()
            .map(|part| part.iter().map(TextUnit::len).collect())
            .collect()
    }

    #[test]
    fn a_partition_is_contiguous_complete_and_never_empty() {
        let texts = ["aaaa", "b", "cc", "dddddd", "e", "ff"];
        for parts in 1..=8 {
            let partitioned = partition_by_bytes(units(&texts), parts);
            assert!(
                partitioned.len() <= parts && !partitioned.is_empty(),
                "{parts} lanes produced {} runs",
                partitioned.len()
            );
            assert!(
                partitioned.iter().all(|part| !part.is_empty()),
                "{parts} lanes produced an empty run"
            );
            let flattened = partitioned
                .iter()
                .flatten()
                .map(|input| input.id().get())
                .collect::<Vec<_>>();
            assert_eq!(
                flattened,
                (0..texts.len() as u64).collect::<Vec<_>>(),
                "{parts} lanes reordered or dropped inputs"
            );
        }
    }

    #[test]
    fn a_partition_balances_bytes_rather_than_input_count() {
        let partitioned = partition_by_bytes(units(&["aaaaaaaa", "b", "c", "d"]), 2);
        assert_eq!(shapes(&partitioned), vec![vec![8], vec![1, 1, 1]]);
    }

    #[test]
    fn fewer_inputs_than_lanes_use_fewer_runs() {
        let partitioned = partition_by_bytes(units(&["a", "b"]), 8);
        assert_eq!(shapes(&partitioned), vec![vec![1], vec![1]]);
    }

    #[test]
    fn lane_count_does_not_change_what_a_vibrato_batch_analyzes_to() {
        let Some(plan) = vibrato_test_plan() else {
            return;
        };
        assert_lanes_preserve_analysis(&plan);
    }

    #[test]
    fn lane_count_does_not_change_what_a_sudachi_batch_analyzes_to() {
        let Some(plan) = sudachi_test_plan() else {
            return;
        };
        assert_lanes_preserve_analysis(&plan);
    }

    struct FailingPlan(TokenSchema);
    struct FailingSession(TokenSchema);

    impl sealed::Plan for FailingPlan {}
    impl AnalyzerPlan for FailingPlan {
        type Session = FailingSession;

        fn schema(&self) -> &TokenSchema {
            &self.0
        }

        fn create_session(&self) -> FailingSession {
            FailingSession(self.0.clone())
        }
    }

    impl sealed::Session for FailingSession {}
    impl AnalyzerSession for FailingSession {
        fn schema(&self) -> &TokenSchema {
            &self.0
        }

        fn analyze_bounded_batch(
            &mut self,
            inputs: Vec<TextUnit>,
            _projection: &BoundProjection,
        ) -> Result<ValidatedAnalysisBatch, AnalysisError> {
            let first = inputs[0].id().get();
            if first == 0 {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(AnalysisError::ProviderFailure(first.to_string()))
        }
    }

    #[test]
    fn the_earliest_failing_run_is_reported_when_a_later_run_fails_first() {
        let schema = TokenSchema::from_keys(["text"]).expect("a one-key schema");
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .expect("the schema binds its own keys");
        let plan = FailingPlan(schema);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .expect("a four-thread pool");

        let error = AnalyzerLanes::new(&plan, 4, &pool)
            .analyze_bounded_batch(units(&["a"; 64]), &projection)
            .expect_err("every run fails");

        assert!(
            matches!(&error, AnalysisError::ProviderFailure(first) if first == "0"),
            "reported {error:?}"
        );
    }

    fn assert_lanes_preserve_analysis<P: AnalyzerPlan + Sync>(plan: &P) {
        let projection = plan
            .schema()
            .bind_projection([AttributeKey::new("upos").expect("upos is a valid key")])
            .expect("every morphology schema binds portable UPOS");
        let texts = [
            "これはテストです。",
            "短い。",
            "少し長い文章を解析してみます。",
            "国立国語研究所で研究をしています。",
            "はい。",
        ];
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .expect("a four-thread pool");

        let mut single = plan.create_session();
        let expected = single
            .analyze_bounded_batch(units(&texts), &projection)
            .expect("single-session analysis");

        for lanes in [1_usize, 2, 3, 8] {
            let mut spread = AnalyzerLanes::new(plan, lanes, &pool);
            let actual = spread
                .analyze_bounded_batch(units(&texts), &projection)
                .expect("lane-parallel analysis");
            assert_eq!(actual, expected, "{lanes} lanes changed the analysis");
        }
    }

    fn fixed_resource(variable: &str) -> Option<String> {
        std::env::var(variable)
            .ok()
            .filter(|path| !path.is_empty() && std::path::Path::new(path).exists())
    }

    fn vibrato_test_plan() -> Option<VibratoPlan> {
        let path = fixed_resource("LINGREP_DICTIONARY_PATH")?;
        let tokenizer = crate::dictionary::create_tokenizer_from_path(&path).ok()?;
        VibratoPlan::with_mode(
            tokenizer,
            std::path::Path::new(&path),
            SegmentationMode::Input,
        )
        .ok()
    }

    fn sudachi_test_plan() -> Option<SudachiPlan> {
        let dictionary = fixed_resource("LINGREP_SUDACHI_DICT_CORE")?;
        let resources = fixed_resource("LINGREP_SUDACHI_RESOURCES")?;
        SudachiPlan::open(
            dictionary.as_ref(),
            SudachiResources::directory(resources),
            SudachiEdition::Core,
            SudachiSplit::C,
            ExtractionProfile::Morphology,
            SegmentationMode::Input,
            NormalizationPolicy::None,
        )
        .ok()
    }
}
