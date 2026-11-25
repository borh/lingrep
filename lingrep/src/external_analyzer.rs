use crate::cli::ExecutionCliConfig;
use crate::error::CliError;
use lingrep_cli_common::external_analyzer::{ExternalPlan as VerifiedPlan, ExternalPlanError};
use lingrep_core::analysis::AnalyzerSession;
use lingrep_core::execution::{
    ExternalAdapterCancellation, ExternalAnalyzerLanes, ExternalAnalyzerSession,
};
use std::{path::Path, sync::Arc};

#[derive(Clone)]
pub(crate) struct ExternalPlan {
    plan: VerifiedPlan,
    config: ExecutionCliConfig,
    cancellation: lingrep_core::execution::CancellationFlag,
}

impl std::ops::Deref for ExternalPlan {
    type Target = VerifiedPlan;

    fn deref(&self) -> &Self::Target {
        &self.plan
    }
}

impl ExternalPlan {
    pub(crate) fn load(
        path: &Path,
        config: &ExecutionCliConfig,
        cancellation: &lingrep_core::execution::CancellationFlag,
    ) -> Result<Self, CliError> {
        let plan = VerifiedPlan::load(
            path,
            config.profile,
            config.segmentation,
            config.normalization,
        )
        .map_err(|error| match error {
            ExternalPlanError::InvalidArgs(message) => CliError::InvalidArgs(message),
            ExternalPlanError::InputIo { path, source } => CliError::InputIo { path, source },
            ExternalPlanError::Io(error) => CliError::Io(error),
        })?;
        if config.adapter_workers.is_some_and(|workers| workers > 1) && !plan.uses_cpu_backend() {
            return Err(CliError::InvalidArgs(
                "--adapter-workers above one requires a CPU external analyzer".into(),
            ));
        }
        Ok(Self {
            plan,
            config: config.clone(),
            cancellation: cancellation.clone(),
        })
    }

    pub(crate) fn session(&self) -> ExternalAnalyzerSession {
        self.session_with_cancellation(ExternalAdapterCancellation::from_flag(&self.cancellation))
    }

    pub(crate) fn create_lanes<'a>(
        &'a self,
        pool: &'a rayon::ThreadPool,
    ) -> Box<dyn AnalyzerSession + 'a> {
        let workers = self.config.adapter_workers.unwrap_or(1);
        if workers == 1 {
            return Box::new(self.session());
        }
        Box::new(ExternalAnalyzerLanes::new(
            pool,
            workers,
            self.plan.schema.clone(),
            &self.cancellation,
            |cancellation| self.session_with_cancellation(cancellation),
        ))
    }

    fn session_with_cancellation(
        &self,
        cancellation: ExternalAdapterCancellation,
    ) -> ExternalAnalyzerSession {
        let format = self.config.diagnostic_format;
        let stderr = self.config.stderr.clone();
        self.plan.session(
            self.config.limits,
            Arc::new(move |bytes| {
                crate::commands::query_support::write_warning(
                    &stderr,
                    format,
                    crate::protocol::diagnostic::DiagnosticStage::Input,
                    "external_analyzer",
                    lingrep_cli_common::sanitize_terminal(&String::from_utf8_lossy(bytes))
                        .into_owned(),
                    None,
                    Vec::new(),
                )
                .map_err(|e| e.to_string())
            }),
            cancellation,
        )
    }
}
