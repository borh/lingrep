//! Declared corpora and their per-corpus runtime and context-memo state.
//!
//! Process-wide resources live on `ServerContext`, keeping per-corpus slots
//! lightweight for lazy builds.

use std::sync::Arc;

use indexmap::IndexMap;
use tokio::sync::Mutex;

use crate::corpus_context::{CorpusContextView, Memo};
use crate::corpus_runtime::{CorpusIdentity, CorpusRuntime};

const MAX_NAME_LEN: usize = 64;

/// Protocol key for a declared corpus (used in the `k` query parameter and
/// registry lookups).
///
/// Restricted to `[A-Za-z0-9_-]{1,64}` so it requires no URL escaping;
/// researcher-facing labels live in [`CorpusSlot::display_name`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CorpusName(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    Empty,
    TooLong,
    InvalidChar(char),
    Reserved,
}

impl std::fmt::Display for NameError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(formatter, "a corpus name must not be empty"),
            Self::TooLong => {
                write!(
                    formatter,
                    "a corpus name must be at most {MAX_NAME_LEN} characters"
                )
            }
            Self::InvalidChar(found) => write!(
                formatter,
                "a corpus name may contain only ASCII letters, digits, '-' and '_'; found {found:?}"
            ),
            Self::Reserved => write!(
                formatter,
                "'{}' is reserved for the --input corpus and may not be declared",
                CorpusName::DEFAULT
            ),
        }
    }
}

impl CorpusName {
    /// Key of the corpus supplied by `--input`.
    pub const DEFAULT: &'static str = "default";

    /// Validates a corpus key from a URL or permalink.
    ///
    /// Accepts `default`; use [`CorpusName::parse_declared`] for operator
    /// `--corpus` declarations.
    pub fn parse(raw: &str) -> Result<Self, NameError> {
        if raw.is_empty() {
            return Err(NameError::Empty);
        }
        if raw.chars().count() > MAX_NAME_LEN {
            return Err(NameError::TooLong);
        }
        if let Some(bad) = raw
            .chars()
            .find(|c| !(c.is_ascii_alphanumeric() || *c == '-' || *c == '_'))
        {
            return Err(NameError::InvalidChar(bad));
        }
        Ok(Self(raw.to_owned()))
    }

    /// Validates a corpus key from `--corpus NAME=PATH`, rejecting the reserved
    /// `default` key.
    pub fn parse_declared(raw: &str) -> Result<Self, NameError> {
        let parsed = Self::parse(raw)?;
        if parsed.as_str() == Self::DEFAULT {
            return Err(NameError::Reserved);
        }
        Ok(parsed)
    }

    #[must_use]
    pub fn default_key() -> Self {
        Self(Self::DEFAULT.to_owned())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Per-corpus runtime handle, display label, and context memo.
///
/// Carries its own `name` so callers do not pass a key and slot separately.
pub struct CorpusSlot {
    pub name: CorpusName,
    pub runtime: Arc<CorpusRuntime>,
    /// Researcher-facing label; arbitrary UTF-8, never a filesystem path.
    pub display_name: String,
    context: Memo<CorpusIdentity, Arc<CorpusContextView>>,
}

impl CorpusSlot {
    #[must_use]
    pub fn new(name: CorpusName, runtime: Arc<CorpusRuntime>, display_name: String) -> Self {
        Self {
            name,
            runtime,
            display_name,
            context: Arc::new(Mutex::new(None)),
        }
    }

    #[must_use]
    pub fn context_slot(&self) -> &Memo<CorpusIdentity, Arc<CorpusContextView>> {
        &self.context
    }
}

/// Declared corpora in declaration order, with the first entry as the default.
pub struct CorpusSet {
    slots: IndexMap<CorpusName, CorpusSlot>,
    default_name: CorpusName,
}

impl CorpusSet {
    /// Builds a corpus set from declaration-ordered slots, using the first entry
    /// as the default.
    ///
    /// # Panics
    ///
    /// Panics if `slots` is empty.
    #[must_use]
    pub fn new(slots: IndexMap<CorpusName, CorpusSlot>) -> Self {
        let default_name = slots
            .keys()
            .next()
            .expect("a validated configuration declares at least one corpus")
            .clone();
        Self {
            slots,
            default_name,
        }
    }

    /// Resolves `name`, or the default corpus when `name` is `None`. Returns
    /// `None` if a supplied key is not declared.
    #[must_use]
    pub fn resolve(&self, name: Option<&str>) -> Option<&CorpusSlot> {
        match name {
            None => self.slots.get(&self.default_name),
            // Lookup only: keys in `slots` are validated at startup, so any
            // invalid key misses the map without running `parse`.
            Some(key) => self.slots.get(&CorpusName(key.to_owned())),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&CorpusName, &CorpusSlot)> {
        self.slots.iter()
    }
}
