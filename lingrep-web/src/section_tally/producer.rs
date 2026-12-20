use std::collections::HashMap;
use std::sync::Arc;

use futures::StreamExt as _;
use lingrep_corpus::ProvenanceView;
use tokio::sync::mpsc;

use super::span_events::SpanSource;
use super::{SpanEvent, SpanEvents, SpanStreamError};

/// Bounded so a fast producer cannot outrun the sweep. 1024 × 32 B ≈ 32 KB.
pub(crate) const CHANNEL_CAPACITY: usize = 1024;

pub(super) enum Message {
    Event(SpanEvent),
    /// The sentinel that distinguishes clean EOF from a dropped sender.
    End,
    Failed(String),
}

pub(super) struct ChannelSource {
    receiver: mpsc::Receiver<Message>,
    ended: bool,
}

impl ChannelSource {
    pub(super) fn next(&mut self) -> Result<Option<SpanEvent>, SpanStreamError> {
        if self.ended {
            return Ok(None);
        }
        match self.receiver.blocking_recv() {
            Some(Message::Event(event)) => Ok(Some(event)),
            Some(Message::End) => {
                self.ended = true;
                Ok(None)
            }
            Some(Message::Failed(cause)) => Err(SpanStreamError::Corpus(cause)),
            None => Err(SpanStreamError::Truncated),
        }
    }
}

/// Streams spans in `span_id` order, mapping labels to vocabulary slots; drain the returned [`SpanEvents`] on a blocking thread, never a runtime worker.
pub fn spawn_span_producer(
    provenance: Arc<ProvenanceView>,
    labels: Vec<String>,
) -> (tokio::task::JoinHandle<()>, SpanEvents) {
    let (sender, receiver) = mpsc::channel(CHANNEL_CAPACITY);
    let handle = tokio::spawn(async move {
        let slots = labels
            .into_iter()
            .enumerate()
            .filter_map(|(slot, label)| u32::try_from(slot).ok().map(|slot| (label, slot)))
            .collect::<HashMap<_, _>>();
        let mut rows = provenance.region_spans_in_span_order();
        let mut failure = None;
        while let Some(row) = rows.next().await {
            let row = match row {
                Ok(row) => row,
                Err(error) => {
                    failure = Some(error.to_string());
                    break;
                }
            };
            // Skip labels outside the vocabulary; the remaining events preserve
            // `span_id` order.
            let Some(slot) = slots.get(&row.label).copied() else {
                continue;
            };
            let event = SpanEvent {
                slot,
                first: row.first_sentence,
                end: row.end_sentence,
            };
            if sender.send(Message::Event(event)).await.is_err() {
                return;
            }
        }
        drop(rows);
        let message = failure.map_or(Message::End, Message::Failed);
        let _ = sender.send(message).await;
    });
    (
        handle,
        SpanEvents::new(SpanSource::Channel(ChannelSource {
            receiver,
            ended: false,
        })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::section_tally::build;
    use crate::snapshot::PatternKey;
    use lingrep_corpus::SectionCoverage;

    fn one_label() -> Vec<SectionCoverage> {
        vec![SectionCoverage {
            label: "methods".to_string(),
            coverage: 1,
        }]
    }

    /// Builds a channel-backed producer over literal events, terminating with `End`.
    fn producer_from(events: Vec<SpanEvent>) -> (tokio::task::JoinHandle<()>, SpanEvents) {
        let (sender, receiver) = mpsc::channel(CHANNEL_CAPACITY);
        let handle = tokio::spawn(async move {
            for event in events {
                if sender.send(Message::Event(event)).await.is_err() {
                    return;
                }
            }
            let _ = sender.send(Message::End).await;
        });
        (
            handle,
            SpanEvents::new(SpanSource::Channel(ChannelSource {
                receiver,
                ended: false,
            })),
        )
    }

    // Multi-thread runtime required: `blocking_recv` blocks a worker thread
    // while the producer task sends.
    #[tokio::test(flavor = "multi_thread")]
    async fn more_trailing_events_than_capacity_still_terminate() {
        let events = (0..(CHANNEL_CAPACITY * 3) as u64)
            .map(|index| SpanEvent {
                slot: 0,
                first: 1_000 + index,
                end: 1_001 + index,
            })
            .collect::<Vec<_>>();
        let (handle, stream) = producer_from(events);
        tokio::task::spawn_blocking(move || {
            let mut builder = build(&one_label(), 1, stream).expect("one label fits");
            builder
                .observe(0, &[PatternKey::new(0).unwrap()], &[])
                .unwrap();
            builder.finish().expect("drains rather than deadlocks");
        })
        .await
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), handle)
            .await
            .expect("the producer joins once the stream is drained")
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dropping_the_receiver_unblocks_a_parked_producer() {
        let events = (0..(CHANNEL_CAPACITY * 3) as u64)
            .map(|index| SpanEvent {
                slot: 0,
                first: index,
                end: index + 1,
            })
            .collect::<Vec<_>>();
        let (handle, stream) = producer_from(events);
        drop(stream);
        tokio::time::timeout(std::time::Duration::from_secs(5), handle)
            .await
            .expect("the producer exits when its receiver goes away")
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_sender_dropped_without_end_is_a_truncation() {
        let (sender, receiver) = mpsc::channel(CHANNEL_CAPACITY);
        tokio::spawn(async move {
            let _ = sender
                .send(Message::Event(SpanEvent {
                    slot: 0,
                    first: 0,
                    end: 1,
                }))
                .await;
        });
        let mut stream = SpanEvents::new(SpanSource::Channel(ChannelSource {
            receiver,
            ended: false,
        }));
        let verdict = tokio::task::spawn_blocking(move || {
            stream.peek().unwrap();
            stream.take();
            stream.peek()
        })
        .await
        .unwrap();
        assert!(matches!(verdict, Err(SpanStreamError::Truncated)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stream_whose_starts_decrease_is_rejected() {
        let (handle, mut stream) = producer_from(vec![
            SpanEvent {
                slot: 0,
                first: 100,
                end: 110,
            },
            SpanEvent {
                slot: 0,
                first: 10,
                end: 20,
            },
        ]);
        let verdict = tokio::task::spawn_blocking(move || {
            stream.peek().unwrap();
            stream.take();
            stream.peek()
        })
        .await
        .unwrap();
        assert!(matches!(
            verdict,
            Err(SpanStreamError::DecreasingStart {
                previous: 100,
                found: 10
            })
        ));
        let _ = handle.await;
    }
}
