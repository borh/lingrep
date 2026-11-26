use std::io;

use lingrep_core::analysis::AnnotatedText;
use lingrep_core::corpus::{AdmittedCorpusEvent, SourceDocument, divisions::validate_metadata};

use crate::{CorpusBuilder, CorpusError};

pub type BuildEntry = (Vec<SourceDocument>, Option<AdmittedCorpusEvent>);

pub fn read_build_window<E>(
    window: &mut Vec<BuildEntry>,
    max_events: usize,
    max_bytes: usize,
    mut next: impl FnMut() -> Result<BuildEntry, E>,
    measure_error: impl Fn(io::Error) -> E,
) -> Result<bool, E> {
    window.clear();
    let mut bytes = 0;
    while window.len() < max_events && bytes < max_bytes {
        let entry = next()?;
        bytes += entry
            .1
            .as_ref()
            .map_or(Ok(0), event_bytes)
            .map_err(&measure_error)?;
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
