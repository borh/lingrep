use super::RenderSinkError;
use crate::direct_source::displayed_text;
use crate::tui::cache::KwicLine;
use crate::tui::paged_store::PagedStoreWriter;
use lingrep_core::execution::{MatchSink, SentenceLocation, SinkControl};
use lingrep_core::fsm::Match;

const KWIC_CONTEXT_SIZE: usize = 25;

pub(super) struct KwicSink {
    pub(super) pattern_name: String,
    pub(super) writer: PagedStoreWriter<KwicLine>,
}

impl MatchSink for KwicSink {
    type Error = RenderSinkError;

    fn push(
        &mut self,
        location: &SentenceLocation,
        sentence: &dyn lingrep_core::token_match::TokenSequence,
        matches: &[Match],
    ) -> Result<SinkControl, RenderSinkError> {
        // Scoped to one pattern, so matches of every other pattern in the
        // catalog are discarded rather than published.
        let mut records_emitted = 0usize;
        for matched in matches
            .iter()
            .filter(|matched| matched.pattern.as_str() == self.pattern_name)
        {
            let before = matched.start.saturating_sub(KWIC_CONTEXT_SIZE)..matched.start;
            let after = matched.end..(matched.end + KWIC_CONTEXT_SIZE).min(sentence.len());
            let line = KwicLine {
                sentence_ordinal: location.corpus_sentence_ordinal,
                pre: displayed_text(sentence, before, location)
                    .map_err(RenderSinkError::Display)?,
                key: displayed_text(sentence, matched.start..matched.end, location)
                    .map_err(RenderSinkError::Display)?,
                post: displayed_text(sentence, after, location)
                    .map_err(RenderSinkError::Display)?,
                match_start: matched.start,
                match_end: matched.end,
            };
            self.writer.push(&line).map_err(RenderSinkError::Storage)?;
            records_emitted += 1;
        }
        Ok(SinkControl::Continue { records_emitted })
    }
}
