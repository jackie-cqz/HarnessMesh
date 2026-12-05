//! Measured native-client usage. Content and workspace selection live outside the journal.
use super::{ProgressState, valid_thread_key};
use crate::{MeshError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

pub const MAX_NOTE_BYTES: usize = 4000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Off,
    Metrics,
    Content,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub session: String,
    pub state: ProgressState,
    pub folder: Option<PathBuf>,
    pub sample: Option<Sample>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    pub event_id: String,
    pub at: i64,
    pub model: Option<String>,
    /// Set both only for cumulative samples. A restart uses a new sequence ID.
    pub sequence: Option<String>,
    pub ordinal: Option<u64>,
    pub tokens: Tokens,
    pub cost: Option<Cost>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tokens {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cached_read_tokens: Option<u64>,
    pub cached_write_tokens: Option<u64>,
    pub input_includes_cached_read: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cost {
    pub currency: String,
    pub nano_amount: u64,
}

impl Observation {
    pub fn validate(&self, now: i64) -> Result<()> {
        if !valid_thread_key(&self.session)
            || matches!(self.state, ProgressState::Other)
            || self.folder.as_ref().is_some_and(|path| !path.is_absolute())
            || self
                .note
                .as_ref()
                .is_some_and(|note| note.len() > MAX_NOTE_BYTES)
        {
            return Err(MeshError::input("invalid native progress observation"));
        }
        if let Some(sample) = &self.sample {
            let limit = |value: Option<u64>| value.is_none_or(|v| v <= 1_000_000_000_000);
            if !valid_thread_key(&sample.event_id)
                || sample.sequence.is_some() != sample.ordinal.is_some()
                || sample
                    .sequence
                    .as_ref()
                    .is_some_and(|id| !valid_thread_key(id))
                || !(now - 30 * 86400..=now + 300).contains(&sample.at)
                || sample.model.as_ref().is_some_and(|model| {
                    model.is_empty()
                        || model.len() > 120
                        || !model
                            .bytes()
                            .all(|part| part.is_ascii_alphanumeric() || b"_./:-".contains(&part))
                })
                || sample.cost.as_ref().is_some_and(|cost| {
                    cost.currency.len() != 3
                        || !cost.currency.bytes().all(|part| part.is_ascii_uppercase())
                        || cost.nano_amount > 1_000_000_000_000_000
                })
                || ![
                    sample.tokens.input_tokens,
                    sample.tokens.output_tokens,
                    sample.tokens.total_tokens,
                    sample.tokens.cached_read_tokens,
                    sample.tokens.cached_write_tokens,
                ]
                .into_iter()
                .all(limit)
                || (sample.tokens.input_includes_cached_read
                    && matches!((sample.tokens.input_tokens,sample.tokens.cached_read_tokens),(Some(input),Some(read)) if read > input))
            {
                return Err(MeshError::input("invalid native usage sample"));
            }
        }
        Ok(())
    }
}

fn delta(previous: &Sample, current: &Sample) -> Sample {
    let diff = |old: Option<u64>, new: Option<u64>| new?.checked_sub(old?);
    let a = &previous.tokens;
    let b = &current.tokens;
    let matching_input = a.input_includes_cached_read == b.input_includes_cached_read;
    let mut sample = current.clone();
    sample.tokens = Tokens {
        input_tokens: matching_input
            .then(|| diff(a.input_tokens, b.input_tokens))
            .flatten(),
        output_tokens: diff(a.output_tokens, b.output_tokens),
        total_tokens: diff(a.total_tokens, b.total_tokens),
        cached_read_tokens: diff(a.cached_read_tokens, b.cached_read_tokens),
        cached_write_tokens: diff(a.cached_write_tokens, b.cached_write_tokens),
        input_includes_cached_read: matching_input && b.input_includes_cached_read,
    };
    sample.cost = previous
        .cost
        .as_ref()
        .zip(current.cost.as_ref())
        .and_then(|(a, b)| {
            (a.currency == b.currency).then_some(())?;
            Some(Cost {
                currency: b.currency.clone(),
                nano_amount: b.nano_amount.checked_sub(a.nano_amount)?,
            })
        });
    sample
}

/// One ledger per execution profile and native session. Prefer settled calls over overlapping snapshots.
pub fn summarize(samples: &[Sample]) -> Option<Value> {
    if samples.is_empty() {
        return None;
    }
    let calls: Vec<_> = samples
        .iter()
        .filter(|sample| sample.sequence.is_none())
        .collect();
    let mut series: BTreeMap<_, BTreeMap<_, &Sample>> = BTreeMap::new();
    for sample in samples {
        let Some((sequence, ordinal)) = sample.sequence.as_ref().zip(sample.ordinal) else {
            continue;
        };
        if !calls.iter().any(|call| call.model == sample.model) {
            series
                .entry((
                    sequence,
                    &sample.model,
                    sample.cost.as_ref().map(|cost| &cost.currency),
                ))
                .or_default()
                .insert(ordinal, sample);
        }
    }
    let deltas: Vec<_> = series
        .values()
        .flat_map(|samples| {
            samples
                .values()
                .zip(samples.values().skip(1))
                .map(|(old, new)| delta(old, new))
        })
        .collect();
    let measured: Vec<_> = calls.iter().copied().chain(deltas.iter()).collect();
    type TokenField = fn(&Tokens) -> Option<u64>;
    let fields: [(&str, TokenField); 5] = [
        ("input_tokens", |tokens| tokens.input_tokens),
        ("output_tokens", |tokens| tokens.output_tokens),
        ("total_tokens", |tokens| tokens.total_tokens),
        ("cached_read_tokens", |tokens| tokens.cached_read_tokens),
        ("cached_write_tokens", |tokens| tokens.cached_write_tokens),
    ];
    let mut totals = serde_json::Map::new();
    let mut coverage = serde_json::Map::new();
    for (name, field) in fields {
        let mut present = 0;
        let mut sum = None;
        for value in measured.iter().filter_map(|sample| field(&sample.tokens)) {
            present += 1;
            sum = Some(sum.unwrap_or(0u64).saturating_add(value));
        }
        totals.insert(name.to_owned(), json!(sum));
        coverage.insert(name.to_owned(), json!(present));
    }
    let (cache_read, cache_input) = measured
        .iter()
        .filter_map(|sample| {
            let tokens = &sample.tokens;
            let (read, input) = tokens.cached_read_tokens.zip(tokens.input_tokens)?;
            (tokens.input_includes_cached_read && read <= input && input > 0)
                .then_some((read, input))
        })
        .fold((0u64, 0u64), |(read, input), (r, i)| {
            (read.saturating_add(r), input.saturating_add(i))
        });
    let mut cost_totals = BTreeMap::<_, u64>::new();
    for cost in measured.iter().filter_map(|sample| sample.cost.as_ref()) {
        let total = cost_totals.entry(&cost.currency).or_default();
        *total = total.saturating_add(cost.nano_amount);
    }
    let costs = cost_totals.into_iter().map(|(currency,amount)| json!({"currency":currency,"amount":amount as f64 / 1_000_000_000.0})).collect::<Vec<_>>();
    let latest = samples
        .iter()
        .max_by_key(|sample| (sample.at, &sample.event_id));
    Some(json!({
        "source":"native_report", "scope":"session", "last_reported_at":latest.map(|sample| sample.at),
        "model":latest.and_then(|sample| sample.model.as_deref()),
        "model_calls":(!calls.is_empty()).then_some(calls.len()), "costs":costs,
        "total_records":samples.len(), "counted_records":measured.len(),
        "cache_rate":(cache_input > 0).then(|| json!({"read_tokens":cache_read,"input_tokens":cache_input})),
        "turn":totals,"coverage":coverage
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(sequence: Option<&str>, ordinal: u64, input: u64) -> Sample {
        Sample {
            event_id: format!("{}-{ordinal}", sequence.unwrap_or("call")),
            at: 0,
            model: Some("flash".into()),
            sequence: sequence.map(str::to_owned),
            ordinal: sequence.map(|_| ordinal),
            tokens: Tokens {
                input_tokens: Some(input),
                cached_read_tokens: Some(input / 2),
                input_includes_cached_read: true,
                ..Tokens::default()
            },
            cost: None,
        }
    }

    #[test]
    fn cumulative_uses_ordered_deltas_and_does_not_count_restart_baseline() {
        let samples = [
            sample(Some("a"), 1, 100),
            sample(Some("a"), 3, 125),
            sample(Some("a"), 2, 120),
            sample(Some("b"), 1, 5),
            sample(Some("b"), 2, 12),
        ];
        let summary = summarize(&samples).unwrap();
        assert_eq!(summary["turn"]["input_tokens"], 32);
        assert_eq!(summary["cache_rate"]["input_tokens"], 32);
        assert!(summary["model_calls"].is_null());
    }

    #[test]
    fn measured_calls_replace_overlapping_cumulative_totals() {
        let samples = [
            sample(Some("a"), 1, 100),
            sample(Some("a"), 2, 125),
            sample(None, 1, 25),
        ];
        let summary = summarize(&samples).unwrap();
        assert_eq!(summary["turn"]["input_tokens"], 25);
        assert_eq!(summary["model_calls"], 1);
    }
}
