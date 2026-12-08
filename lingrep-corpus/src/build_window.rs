use std::io;

use lingrep_core::analysis::AnnotatedText;
use lingrep_core::corpus::{AdmittedCorpusEvent, SourceDocument, divisions::validate_metadata};

use crate::{CorpusBuilder, CorpusError};

pub type BuildEntry = (Vec<SourceDocument>, Option<AdmittedCorpusEvent>);

/// An entry that would take a non-empty window past `max_bytes` is stored in
/// `held` and starts the next window, so only a window of one entry can exceed
/// `max_bytes`. Pass the same `held` to every call over one source.
pub fn read_build_window<E>(
    window: &mut Vec<BuildEntry>,
    held: &mut Option<(BuildEntry, usize)>,
    max_events: usize,
    max_bytes: usize,
    mut next: impl FnMut() -> Result<BuildEntry, E>,
    measure_error: impl Fn(io::Error) -> E,
) -> Result<bool, E> {
    window.clear();
    let mut bytes = 0_usize;
    while window.len() < max_events && bytes < max_bytes {
        let (entry, entry_bytes) = if let Some(held) = held.take() {
            held
        } else {
            let entry = next()?;
            let entry_bytes = entry
                .1
                .as_ref()
                .map_or(Ok(0), event_bytes)
                .map_err(&measure_error)?;
            (entry, entry_bytes)
        };
        if !window.is_empty() && bytes.saturating_add(entry_bytes) > max_bytes {
            *held = Some((entry, entry_bytes));
            return Ok(false);
        }
        bytes = bytes.saturating_add(entry_bytes);
        let eof = entry.1.is_none();
        window.push(entry);
        if eof {
            return Ok(true);
        }
    }
    Ok(false)
}

fn event_bytes(event: &AdmittedCorpusEvent) -> io::Result<usize> {
    match event {
        AdmittedCorpusEvent::DocumentStart { metadata, .. } => validate_metadata(metadata),
        AdmittedCorpusEvent::DivisionStart(division) => validate_metadata(&division.metadata),
        AdmittedCorpusEvent::Sentence(sentence) => Ok(validate_metadata(&sentence.metadata)?
            + AnnotatedText::annotation_bytes(&sentence.annotations)
            + sentence.text.len()
            + sentence.document_relations.as_deref().map_or(
                0,
                lingrep_core::corpus::document_relations::SentenceRelations::resident_bytes,
            )
            + sentence
                .active_labels
                .iter()
                .map(|label| label.len() + size_of::<String>())
                .sum::<usize>()
            + serde_json::to_vec(&sentence.structure.observations)?.len()),
        _ => Ok(0),
    }
}

pub fn replay_build_window<E>(
    builder: &mut CorpusBuilder,
    window: &mut Vec<BuildEntry>,
    active_source: &mut Option<SourceDocument>,
    register_error: impl Fn(CorpusError) -> E,
    mut before_event: impl FnMut() -> Result<(), E>,
    mut push: impl FnMut(&mut CorpusBuilder, AdmittedCorpusEvent) -> Result<(), E>,
) -> Result<(), E> {
    for (documents, event) in window.drain(..) {
        for document in documents {
            builder
                .register_discovered_source(&document)
                .map_err(&register_error)?;
            *active_source = Some(document);
        }
        let Some(event) = event else {
            break;
        };
        before_event()?;
        if let AdmittedCorpusEvent::DocumentStart {
            id, source_name, ..
        } = &event
        {
            let physical = active_source
                .as_ref()
                .ok_or_else(|| register_error(CorpusError::SourceInventoryMismatch))?;
            builder
                .register_admitted_document_from_source(id.get(), source_name, physical)
                .map_err(&register_error)?;
        }
        push(builder, event)?;
    }
    Ok(())
}
