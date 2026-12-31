//! Append-only checkpoint notes are evidence, never permission to perform an action.
use crate::CoreError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
const PREFIX: &str = "LK checkpoint v1\n";
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Proposed,
    Approved,
    InProgress,
    Completed,
    Cancelled,
    Superseded,
}
#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub job_id: String,
    pub state: State,
    pub goal: String,
    pub verified_progress: String,
    pub next_action: String,
    pub blockers: String,
    pub previous_source: Option<String>,
    pub evidence_source: Option<String>,
}
fn invalid() -> CoreError {
    CoreError::Invalid("invalid checkpoint, predecessor or evidence".into())
}
impl Checkpoint {
    pub fn parse(v: &Value) -> Result<Self, CoreError> {
        let c: Self = serde_json::from_value(v.clone()).map_err(|_| invalid())?;
        if c.job_id.is_empty()
            || c.job_id.len() > 64
            || !c
                .job_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            || [&c.goal, &c.verified_progress, &c.next_action, &c.blockers]
                .iter()
                .any(|s| s.len() > 512 || s.trim().is_empty())
            || [&c.previous_source, &c.evidence_source]
                .into_iter()
                .flatten()
                .any(|s| s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
            || (matches!(c.state, State::Completed | State::Superseded)
                && (c.evidence_source.is_none() || c.previous_source == c.evidence_source))
        {
            return Err(invalid());
        }
        Ok(c)
    }
    pub fn decode(body: &str) -> Option<Self> {
        Self::parse(&serde_json::from_str(body.strip_prefix(PREFIX)?).ok()?).ok()
    }
    pub fn encode(&self, prior: Option<&str>) -> Result<String, CoreError> {
        if let Some(body) = prior {
            let p = Self::decode(body).ok_or_else(invalid)?;
            if p.job_id != self.job_id
                || self.previous_source.is_none()
                || matches!(
                    p.state,
                    State::Completed | State::Cancelled | State::Superseded
                )
                || !matches!(
                    (p.state, self.state),
                    (State::Proposed, State::Approved)
                        | (State::Approved, State::InProgress | State::Completed)
                        | (State::InProgress, State::InProgress | State::Completed)
                        | (_, State::Cancelled | State::Superseded)
                )
            {
                return Err(invalid());
            }
        } else if self.state != State::Proposed || self.previous_source.is_some() {
            return Err(invalid());
        }
        Ok(format!("{PREFIX}{}", json!(self)))
    }
    pub fn summary(&self) -> Value {
        json!({"job_id":self.job_id,"recorded_state":self.state,"previous_source":self.previous_source,"evidence_source":self.evidence_source,"automatic_replay":false})
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completion_needs_evidence_and_cannot_restart() {
        let mut input = json!({"job_id":"feature-1","goal":"publish","verified_progress":"draft","next_action":"review","blockers":"none","state":"proposed"});
        let first = Checkpoint::parse(&input).unwrap().encode(None).unwrap();
        input["previous_source"] = json!("a".repeat(32));
        input["state"] = json!("approved");
        let approved = Checkpoint::parse(&input)
            .unwrap()
            .encode(Some(&first))
            .unwrap();
        input["state"] = json!("completed");
        assert!(Checkpoint::parse(&input).is_err());
        input["evidence_source"] = json!("b".repeat(32));
        let c = Checkpoint::parse(&input).unwrap();
        let done = c.encode(Some(&approved)).unwrap();
        assert!(c.encode(Some(&done)).is_err());
        assert!(c.encode(Some(&first)).is_err());
        assert!(c.encode(None).is_err());
        assert_eq!(
            Checkpoint::decode(&done).unwrap().summary()["automatic_replay"],
            false
        );
    }
}
