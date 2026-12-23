//! Videos served from memory, for benchmarks and tests without a service.

use std::collections::HashMap;

use super::{Author, Authors, Error, Order, Page, Query, Record, Source};
use crate::StreamCancel;

/// Draws a version's still as an encoded image.
type Draw = dyn Fn(&Record) -> Option<Vec<u8>> + Send + Sync;

/// Answers as Core does: ordered, filtered and paged by it.
pub struct Fake {
    /// Each with the second it was published, the newest first.
    records: Vec<(f64, Record)>,
    draw: Box<Draw>,
}

impl Fake {
    /// Serve `records`, the latest version of each video, drawing their
    /// stills with `draw` when they are read.
    pub fn new(
        records: Vec<Record>,
        draw: impl Fn(&Record) -> Option<Vec<u8>> + Send + Sync + 'static,
    ) -> Self {
        let mut records: Vec<(f64, Record)> = records
            .into_iter()
            .map(|record| (seconds(&record.created_at), record))
            .collect();
        records.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.id.cmp(&a.1.id)));
        Self {
            records,
            draw: Box::new(draw),
        }
    }
}

fn seconds(at: &str) -> f64 {
    crate::views::epoch_seconds(at).unwrap_or(0.0)
}

fn live(cancel: &StreamCancel) -> Result<(), Error> {
    if cancel.is_live() {
        Ok(())
    } else {
        Err(Error::Cancelled)
    }
}

impl Source for Fake {
    fn list(
        &self,
        query: &Query,
        before: Option<u64>,
        limit: usize,
        cancel: &StreamCancel,
    ) -> Result<Page, Error> {
        live(cancel)?;
        // Its own checks are the client's.
        query.path(before, limit)?;
        let words: Vec<String> = query
            .search
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let from = query.from.as_deref().map(seconds);
        let until = query.until.as_deref().map(seconds);
        let mut matching: Vec<&Record> = self
            .records
            .iter()
            .filter(|(at, record)| {
                let title = record.title.to_lowercase();
                query
                    .author_id
                    .as_ref()
                    .is_none_or(|id| *id == record.author_id)
                    && from.is_none_or(|from| *at >= from)
                    && until.is_none_or(|until| *at < until)
                    && words.iter().all(|word| title.contains(word))
            })
            .map(|(_, record)| record)
            .collect();
        match query.order {
            Order::Newest => {}
            Order::Oldest => matching.reverse(),
            Order::Title => matching.sort_by_cached_key(|record| record.title.to_lowercase()),
        }
        let start = match before {
            Some(before) => {
                1 + matching
                    .iter()
                    .position(|record| record.id == before)
                    .ok_or(Error::Invalid)?
            }
            None => 0,
        };
        let items: Vec<Record> = matching[start..]
            .iter()
            .take(limit)
            .map(|&record| record.clone())
            .collect();
        let has_more = start + items.len() < matching.len();
        Ok(Page {
            next_before_id: items.last().filter(|_| has_more).map(|last| last.id),
            has_more,
            items,
        })
    }

    fn authors(&self, cancel: &StreamCancel) -> Result<Authors, Error> {
        live(cancel)?;
        let mut items: Vec<Author> = Vec::new();
        let mut places: HashMap<&str, usize> = HashMap::new();
        for (_, record) in &self.records {
            let place = *places.entry(&record.author_id).or_insert_with(|| {
                items.push(Author {
                    author_id: record.author_id.clone(),
                    author_name: record.author_name.clone(),
                    agent_name: record.agent_name.clone(),
                    videos: 0,
                    latest_at: record.created_at.clone(),
                });
                items.len() - 1
            });
            items[place].videos += 1;
        }
        Ok(Authors {
            items,
            total: self.records.len() as u64,
        })
    }

    fn still(&self, record: &Record, cancel: &StreamCancel) -> Result<Vec<u8>, Error> {
        live(cancel)?;
        let image = (self.draw)(record).ok_or(Error::Missing)?;
        live(cancel)?;
        Ok(image)
    }
}
