use crate::models::{Message, Usage};
use crate::usage::estimate_usage_cost_usd;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Running,
    Verifying,
    Paused,
    Complete,
}

// A saved generation is history, not authority to start a new one.
fn restore_status<'de, D: Deserializer<'de>>(de: D) -> Result<Status, D::Error> {
    Ok(match Status::deserialize(de)? {
        Status::Running | Status::Verifying => Status::Paused,
        status => status,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Criterion {
    pub text: String,
    pub evidence: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Goal {
    pub objective: String,
    pub start_index: usize,
    pub criteria: Vec<Criterion>,
    #[serde(deserialize_with = "restore_status")]
    pub status: Status,
    pub reason: Option<String>,
    pub tokens: u64,
    pub cost_usd: f64,
    #[serde(default)]
    pub has_unpriced_usage: bool,
    pub rounds: u32,
    pub token_limit: Option<u64>,
    pub cost_limit: Option<f64>,
    pub time_limit_ms: Option<u64>,
    pub verifier: Option<String>,
    #[serde(rename = "elapsedMs")]
    clock: Clock,
    #[serde(skip)]
    progress: Progress,
}

// Persist active time even mid-run, without counting downtime or wall-clock changes.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(transparent)]
struct Clock {
    saved_ms: u64,
    #[serde(skip)]
    started: Option<Instant>,
}

impl Clock {
    fn elapsed_ms(&self) -> u64 {
        self.saved_ms.saturating_add(
            self.started
                .map_or(0, |start| start.elapsed().as_millis() as u64),
        )
    }

    fn stop(&mut self) {
        self.saved_ms = self.elapsed_ms();
        self.started = None;
    }
}

impl Serialize for Clock {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.elapsed_ms())
    }
}

#[derive(Debug, Clone, Default)]
struct Progress {
    recent: [Option<u64>; 4],
    repeats: u8,
    best_verified: usize,
    idle_reviews: u8,
}

impl Goal {
    pub fn new(objective: String, start_index: usize) -> Self {
        Self {
            objective,
            start_index,
            criteria: Vec::new(),
            status: Status::Running,
            reason: None,
            tokens: 0,
            cost_usd: 0.0,
            has_unpriced_usage: false,
            rounds: 0,
            token_limit: Some(200_000),
            cost_limit: None,
            time_limit_ms: Some(3_600_000),
            verifier: None,
            clock: Clock {
                saved_ms: 0,
                started: Some(Instant::now()),
            },
            progress: Progress::default(),
        }
    }

    pub fn active(&self) -> bool {
        matches!(self.status, Status::Running | Status::Verifying)
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.clock.elapsed_ms()
    }

    pub fn pause(&mut self, reason: String) {
        self.clock.stop();
        self.status = Status::Paused;
        self.reason = Some(reason);
    }

    pub fn resume(&mut self) {
        self.clock.started.get_or_insert_with(Instant::now);
        self.status = Status::Running;
        self.reason = None;
        self.progress = Progress {
            best_verified: self.verified(),
            ..Progress::default()
        };
    }

    pub fn complete(&mut self) {
        self.clock.stop();
        self.status = Status::Complete;
        self.reason = None;
    }

    pub fn exhausted(&self) -> bool {
        self.token_limit.is_some_and(|limit| self.tokens >= limit)
            || self
                .cost_limit
                .is_some_and(|limit| self.has_unpriced_usage || self.cost_usd >= limit)
            || self
                .time_limit_ms
                .is_some_and(|limit| self.elapsed_ms() >= limit)
    }

    pub fn charge(&mut self, model: &str, usage: &Usage) {
        self.tokens = self
            .tokens
            .saturating_add(crate::usage::usage_total_tokens(usage));
        match estimate_usage_cost_usd(Some(model), usage) {
            Some(cost) => self.cost_usd += cost,
            None => self.has_unpriced_usage = true,
        }
    }

    /// Fingerprint the ordered batch without transient call IDs or durations. A short
    /// history catches alternating loops without retaining another copy of tool output.
    pub fn record_round(&mut self, messages: &[Message]) -> bool {
        self.rounds = self.rounds.saturating_add(1);
        let mut hash = DefaultHasher::new();
        let mut failed = false;
        for message in messages {
            let tool = message.tool_info.as_ref();
            let error = message.error == Some(true) || tool.is_some_and(|t| t.is_error);
            failed |= error;
            error.hash(&mut hash);
            if let Some(tool) = tool {
                tool.name.hash(&mut hash);
                tool.args.hash(&mut hash);
                tool.post_write_hash.hash(&mut hash);
            }
            message.content.hash(&mut hash);
        }
        let fingerprint = Some(hash.finish());
        let progress = &mut self.progress;
        if progress.recent.contains(&fingerprint) {
            progress.repeats = progress.repeats.saturating_add(1);
        } else {
            progress.repeats = 0;
            if !failed {
                progress.idle_reviews = 0;
            }
        }
        progress.recent.rotate_right(1);
        progress.recent[0] = fingerprint;
        progress.repeats >= if failed { 2 } else { 3 }
    }

    fn verified(&self) -> usize {
        self.criteria
            .iter()
            .filter(|c| c.evidence.as_ref().is_some_and(|e| !e.trim().is_empty()))
            .count()
    }

    /// Rewording feedback or toggling the same checks isn't new evidence.
    pub fn stalled_review(&mut self) -> bool {
        let verified = self.verified();
        let progress = &mut self.progress;
        if verified > progress.best_verified {
            progress.best_verified = verified;
            progress.idle_reviews = 0;
        } else {
            progress.idle_reviews = progress.idle_reviews.saturating_add(1);
        }
        progress.idle_reviews >= 3
    }

    pub fn set_budget(&mut self, args: &str) -> bool {
        let mut words = args.split_whitespace();
        let (kind, value) = match (words.next(), words.next(), words.next()) {
            (Some("off"), None, None) => {
                self.token_limit = None;
                self.cost_limit = None;
                self.time_limit_ms = None;
                return true;
            }
            (Some(value), None, None) => ("tokens", value),
            (Some(kind), Some(value), None) => (kind, value),
            _ => return false,
        };
        match (kind, value) {
            ("tokens", "off") => self.token_limit = None,
            ("time", "off") => self.time_limit_ms = None,
            ("cost", "off") => self.cost_limit = None,
            ("cost", value) => {
                let Ok(cost) = value.parse::<f64>() else {
                    return false;
                };
                if !cost.is_finite() || cost <= 0.0 {
                    return false;
                }
                self.cost_limit = Some(cost);
            }
            ("tokens" | "time", value) => {
                let (number, suffix) =
                    value.split_at(value.bytes().take_while(u8::is_ascii_digit).count());
                let scale = match (kind, suffix) {
                    ("tokens", "") => 1,
                    ("tokens", "k" | "K") | ("time", "s") => 1_000,
                    ("tokens", "m" | "M") => 1_000_000,
                    ("time", "m") => 60_000,
                    ("time", "h") => 3_600_000,
                    _ => return false,
                };
                let Some(limit) = number
                    .parse::<u64>()
                    .ok()
                    .and_then(|n| n.checked_mul(scale))
                    .filter(|n| *n > 0)
                else {
                    return false;
                };
                if kind == "time" {
                    self.time_limit_ms = Some(limit);
                } else {
                    self.token_limit = Some(limit);
                }
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(content: &str, failed: bool) -> Message {
        serde_json::from_value(serde_json::json!({
            "id": "one", "role": "tool", "content": content,
            "toolInfo": { "name": "bash", "args": "check", "isError": failed }
        }))
        .unwrap()
    }

    #[test]
    fn restore_never_restarts_work_or_loses_progress() {
        let mut goal = Goal::new("Fix tests".into(), 5);
        goal.criteria.push(Criterion {
            text: "Compile".into(),
            evidence: Some("passed".into()),
        });
        goal.clock.saved_ms = 1200;
        goal.tokens = 150;
        for status in [Status::Running, Status::Verifying] {
            goal.status = status;
            let restored: Goal =
                serde_json::from_value(serde_json::to_value(&goal).unwrap()).unwrap();
            assert_eq!(restored.status, Status::Paused);
            assert!(!restored.active());
            assert_eq!(restored.elapsed_ms(), restored.clock.saved_ms);
            assert!(restored.elapsed_ms() >= 1200);
            assert_eq!(restored.criteria[0].evidence.as_deref(), Some("passed"));
            assert_eq!((restored.tokens, restored.start_index), (150, 5));
        }
        goal.complete();
        let restored: Goal = serde_json::from_value(serde_json::to_value(&goal).unwrap()).unwrap();
        assert_eq!(restored.status, Status::Complete);
        assert_eq!(restored.elapsed_ms(), goal.elapsed_ms());
    }

    #[test]
    fn budgets_validate_atomically_and_apply_independently() {
        let mut goal = Goal::new("work".into(), 0);
        assert!(goal.set_budget("250k"));
        assert!(goal.set_budget("cost 2.50"));
        assert!(goal.set_budget("time 45m"));
        for invalid in [
            "",
            "0",
            "18446744073709551615k",
            "cost NaN",
            "cost inf",
            "cost -1",
            "time 0s",
            "time 45",
            "time µ",
            "off extra",
        ] {
            assert!(!goal.set_budget(invalid));
            assert_eq!(goal.token_limit, Some(250_000));
            assert_eq!(goal.cost_limit, Some(2.5));
            assert_eq!(goal.time_limit_ms, Some(2_700_000));
        }
        goal.pause("interrupted".into());
        goal.clock.saved_ms = 2_700_000;
        assert!(goal.exhausted());
        assert!(goal.set_budget("time off"));
        assert!(!goal.exhausted());
        goal.cost_usd = 2.5;
        assert!(goal.exhausted());
        assert!(goal.set_budget("off"));
        assert!(!goal.exhausted());
    }

    #[test]
    fn unpriced_work_blocks_only_explicit_cost_budgets_even_after_restore() {
        let mut goal = Goal::new("work".into(), 0);
        let mut usage = Usage {
            total_tokens: Some(123),
            pricing: Some(Default::default()),
            reported_cost_usd: Some(0.0),
            ..Default::default()
        };
        assert!(goal.set_budget("cost 1"));
        goal.charge("unknown", &usage);
        assert!(!goal.exhausted());
        usage.reported_cost_usd = None;
        goal.charge("unknown", &usage);
        assert!(goal.exhausted());
        let mut restored: Goal =
            serde_json::from_value(serde_json::to_value(goal).unwrap()).unwrap();
        assert!(restored.exhausted());
        assert!(restored.set_budget("cost off"));
        assert!(!restored.exhausted());
        assert_eq!(restored.tokens, 246);
    }

    #[test]
    fn repeated_failures_pause_without_resetting_charges_on_resume() {
        let mut goal = Goal::new("work".into(), 0);
        let mut batch = [result("failed", true)];
        assert!(!goal.record_round(&batch));
        batch[0].tool_call_id = Some("new invocation".into());
        assert!(!goal.record_round(&batch));
        assert!(goal.record_round(&batch));
        let usage = Usage {
            prompt_tokens: Some(150_000),
            cached_tokens: Some(50_000),
            completion_tokens: Some(50_000),
            reported_cost_usd: Some(0.5),
            ..Usage::default()
        };
        goal.charge("gpt-4o", &usage);
        goal.pause("repeated failures".into());
        goal.resume();
        assert!(!goal.record_round(&batch));
        assert_eq!(goal.rounds, 4);
        assert_eq!(goal.tokens, 200_000);
        assert!(goal.exhausted());
        assert_eq!(goal.cost_usd, 0.5);
        goal.charge(
            "gpt-4o",
            &Usage {
                total_tokens: Some(u64::MAX),
                ..usage
            },
        );
        assert_eq!(goal.tokens, u64::MAX);
    }

    #[test]
    fn unchanged_tool_cycles_and_reviews_stop_but_new_evidence_earns_more_work() {
        let mut goal = Goal::new("work".into(), 0);
        let a = [result("one", false)];
        let b = [result("two", false)];
        for batch in [&a, &b, &a, &b] {
            assert!(!goal.record_round(batch));
        }
        assert!(goal.record_round(&a));
        goal.pause("loop".into());
        goal.resume();
        goal.criteria.push(Criterion {
            text: "check".into(),
            evidence: None,
        });
        assert!(!goal.stalled_review());
        assert!(!goal.stalled_review());
        assert!(!goal.record_round(&a));
        assert!(!goal.stalled_review());
        assert!(!goal.stalled_review());
        goal.criteria[0].evidence = Some("passed".into());
        assert!(!goal.stalled_review());
        assert!(!goal.stalled_review());
        assert!(!goal.stalled_review());
        assert!(goal.stalled_review());
    }
}
