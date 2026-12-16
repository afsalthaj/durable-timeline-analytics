// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
//! Which durable runtime executes a timeline.
//!
//! `TIMELINE_BACKEND=golem` (the default) uses Golem agents.
//! `TIMELINE_BACKEND=temporal` uses Temporal workflows. `TEMPORAL_ADDRESS=local`
//! hosts those workflows in-process. Any other address is a Temporal frontend
//! (`host:port`); run `timeline-temporal-worker` against the same task queue.
mod cluster;
mod golem;
mod graph;
mod local;
mod workflow;

use std::path::PathBuf;

use common_lib::{
    AgentName, AggregationConfig, AggregationResult, Event, InitializeResult, MetricName,
    SessionId, StatePoint, TimeLineOp,
};

pub use golem::GolemBackend;
pub use local::LocalTemporal;
pub use workflow::{AggregatorWorkflow, TimelineSessionWorkflow};

const ENV_BACKEND: &str = "TIMELINE_BACKEND";
const ENV_TEMPORAL_ADDRESS: &str = "TEMPORAL_ADDRESS";
const ENV_TEMPORAL_NAMESPACE: &str = "TEMPORAL_NAMESPACE";
const ENV_TEMPORAL_TASK_QUEUE: &str = "TEMPORAL_TASK_QUEUE";

/// Failure from either runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendError {
    message: String,
}

impl BackendError {
    pub fn new(message: impl Into<String>) -> Self {
        BackendError {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for BackendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BackendError {}

impl From<timeline_client::ClientError> for BackendError {
    fn from(error: timeline_client::ClientError) -> Self {
        BackendError::new(error.to_string())
    }
}

/// Where a timeline runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendKind {
    Golem,
    Temporal,
}

impl BackendKind {
    pub fn parse(value: &str) -> Result<Self, BackendError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "golem" => Ok(BackendKind::Golem),
            "temporal" => Ok(BackendKind::Temporal),
            other => Err(BackendError::new(format!(
                "TIMELINE_BACKEND must be golem or temporal, got {other}"
            ))),
        }
    }
}

impl std::fmt::Display for BackendKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            BackendKind::Golem => "golem",
            BackendKind::Temporal => "temporal",
        })
    }
}

/// `local` runs the Temporal workflows in this process. Anything else is a server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TemporalAddress {
    Local,
    Cluster(String),
}

impl TemporalAddress {
    pub fn parse(value: &str) -> Self {
        let trimmed = value.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("local") {
            TemporalAddress::Local
        } else {
            TemporalAddress::Cluster(trimmed.to_string())
        }
    }
}

/// The selected runtime. Clone shares the Temporal state; Golem clones the CLI client.
#[derive(Clone)]
pub enum TimelineRuntime {
    Golem(GolemBackend),
    Temporal(TemporalHost),
}

#[derive(Clone)]
pub enum TemporalHost {
    Local(LocalTemporal),
    Cluster(std::sync::Arc<cluster::ClusterTemporal>),
}

impl TimelineRuntime {
    /// Reads `TIMELINE_BACKEND`, `TEMPORAL_ADDRESS`, `TEMPORAL_NAMESPACE`, and
    /// `TEMPORAL_TASK_QUEUE`. Golem uses `app_dir` as the application directory.
    pub fn from_env(app_dir: impl Into<PathBuf>) -> Result<Self, BackendError> {
        let kind = BackendKind::parse(&std::env::var(ENV_BACKEND).unwrap_or_default())?;
        match kind {
            BackendKind::Golem => Ok(TimelineRuntime::Golem(GolemBackend::new(app_dir))),
            BackendKind::Temporal => {
                let address = TemporalAddress::parse(
                    &std::env::var(ENV_TEMPORAL_ADDRESS).unwrap_or_default(),
                );
                let namespace =
                    std::env::var(ENV_TEMPORAL_NAMESPACE).unwrap_or_else(|_| "default".to_string());
                let task_queue = std::env::var(ENV_TEMPORAL_TASK_QUEUE)
                    .unwrap_or_else(|_| "timeline".to_string());
                match address {
                    TemporalAddress::Local => Ok(TimelineRuntime::Temporal(TemporalHost::Local(
                        LocalTemporal::new(),
                    ))),
                    TemporalAddress::Cluster(address) => {
                        let cluster =
                            cluster::ClusterTemporal::connect(&address, &namespace, &task_queue)?;
                        Ok(TimelineRuntime::Temporal(TemporalHost::Cluster(
                            std::sync::Arc::new(cluster),
                        )))
                    }
                }
            }
        }
    }

    pub fn kind(&self) -> BackendKind {
        match self {
            TimelineRuntime::Golem(_) => BackendKind::Golem,
            TimelineRuntime::Temporal(_) => BackendKind::Temporal,
        }
    }

    pub fn initialize(
        &self,
        session: &SessionId,
        metric: &MetricName,
        timeline: &TimeLineOp,
        aggregation: Option<&AggregationConfig>,
    ) -> Result<InitializeResult, BackendError> {
        match self {
            TimelineRuntime::Golem(backend) => {
                backend.initialize(session, metric, timeline, aggregation)
            }
            TimelineRuntime::Temporal(TemporalHost::Local(backend)) => {
                backend.initialize(session, metric, timeline, aggregation)
            }
            TimelineRuntime::Temporal(TemporalHost::Cluster(backend)) => {
                backend.initialize(session, metric, timeline, aggregation)
            }
        }
    }

    pub fn ingest(
        &self,
        session: &SessionId,
        metric: &MetricName,
        leaves: &[AgentName],
        event: &Event,
    ) -> Result<(), BackendError> {
        match self {
            TimelineRuntime::Golem(backend) => backend.ingest(leaves, event),
            TimelineRuntime::Temporal(TemporalHost::Local(backend)) => {
                backend.ingest(session, metric, leaves, event)
            }
            TimelineRuntime::Temporal(TemporalHost::Cluster(backend)) => {
                backend.ingest(session, metric, leaves, event)
            }
        }
    }

    pub fn leaf_at(
        &self,
        agent: &AgentName,
        time: u64,
    ) -> Result<Option<StatePoint>, BackendError> {
        match self {
            TimelineRuntime::Golem(backend) => backend.leaf_at(agent, time),
            TimelineRuntime::Temporal(TemporalHost::Local(backend)) => backend.leaf_at(agent, time),
            TimelineRuntime::Temporal(TemporalHost::Cluster(backend)) => {
                backend.leaf_at(agent, time)
            }
        }
    }

    pub fn derived_at(
        &self,
        agent: &AgentName,
        time: u64,
    ) -> Result<Option<StatePoint>, BackendError> {
        match self {
            TimelineRuntime::Golem(backend) => backend.derived_at(agent, time),
            TimelineRuntime::Temporal(TemporalHost::Local(backend)) => {
                backend.derived_at(agent, time)
            }
            TimelineRuntime::Temporal(TemporalHost::Cluster(backend)) => {
                backend.derived_at(agent, time)
            }
        }
    }

    pub fn aggregation(&self, agent: &AgentName) -> Result<AggregationResult, BackendError> {
        match self {
            TimelineRuntime::Golem(backend) => backend.aggregation(agent),
            TimelineRuntime::Temporal(TemporalHost::Local(backend)) => backend.aggregation(agent),
            TimelineRuntime::Temporal(TemporalHost::Cluster(backend)) => backend.aggregation(agent),
        }
    }

    pub fn aggregation_at(
        &self,
        agent: &AgentName,
        time: u64,
    ) -> Result<AggregationResult, BackendError> {
        match self {
            TimelineRuntime::Golem(backend) => backend.aggregation_at(agent, time),
            TimelineRuntime::Temporal(TemporalHost::Local(backend)) => {
                backend.aggregation_at(agent, time)
            }
            TimelineRuntime::Temporal(TemporalHost::Cluster(backend)) => {
                backend.aggregation_at(agent, time)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_kind_parses_golem_and_temporal() -> Result<(), BackendError> {
        assert_eq!(BackendKind::parse("")?, BackendKind::Golem);
        assert_eq!(BackendKind::parse("Golem")?, BackendKind::Golem);
        assert_eq!(BackendKind::parse("temporal")?, BackendKind::Temporal);
        assert!(BackendKind::parse("flink").is_err());
        Ok(())
    }

    #[test]
    fn temporal_address_local_is_in_process() {
        assert_eq!(TemporalAddress::parse(""), TemporalAddress::Local);
        assert_eq!(TemporalAddress::parse("local"), TemporalAddress::Local);
        assert_eq!(
            TemporalAddress::parse("127.0.0.1:7233"),
            TemporalAddress::Cluster("127.0.0.1:7233".to_string())
        );
    }

    #[test]
    fn local_temporal_counts_seek_window_cirr() -> Result<(), BackendError> {
        let runtime = TimelineRuntime::Temporal(TemporalHost::Local(LocalTemporal::new()));
        let session = SessionId::new("sess-42");
        let metric = MetricName::new("cirr");
        let init = runtime.initialize(&session, &metric, &duration_of_buffer_after_seek(), None)?;
        let leaves = init.leaf_agents.clone();
        for (time, state) in [(100, "play"), (200, "seek"), (202, "buffer")] {
            runtime.ingest(&session, &metric, &leaves, &player(time, state))?;
        }
        let value = |time: u64| -> Result<Option<common_lib::EventValue>, BackendError> {
            Ok(runtime
                .derived_at(&init.root_agent, time)?
                .map(|point| point.value))
        };
        assert_eq!(value(202)?, Some(common_lib::EventValue::IntValue(0)));
        assert_eq!(value(250)?, Some(common_lib::EventValue::IntValue(45)));
        Ok(())
    }

    #[test]
    fn local_temporal_counts_a_session_that_is_not_buffering() -> Result<(), BackendError> {
        use common_lib::{AggregationConfig, AggregationFunction, CompareOp, EventColumnName};
        let runtime = TimelineRuntime::Temporal(TemporalHost::Local(LocalTemporal::new()));
        let session = SessionId::new("s1");
        let metric = MetricName::new("buffering");
        let timeline = TimeLineOp::compare(
            CompareOp::EqualTo,
            TimeLineOp::TlLatestEventToState(EventColumnName::new("playerStateChange")),
            common_lib::EventValue::StringValue("buffer".into()),
        );
        let aggregation = AggregationConfig {
            group_by_column: EventColumnName::new("cdn"),
            functions: vec![AggregationFunction::Count, AggregationFunction::Sum],
        };
        let init = runtime.initialize(&session, &metric, &timeline, Some(&aggregation))?;
        let mut event = player(10, "play");
        event.fields.push(common_lib::EventField::new(
            "cdn",
            common_lib::EventValue::StringValue("akamai".into()),
        ));
        runtime.ingest(&session, &metric, &init.leaf_agents, &event)?;
        let aggregator = AgentName::for_aggregator(
            &metric,
            &aggregation.group_by_column,
            &common_lib::EventValue::StringValue("akamai".into()),
        );
        let result = runtime.aggregation(&aggregator)?;
        assert_eq!(result.count, 1);
        assert_eq!(result.sum, 0.0);
        Ok(())
    }

    fn player(time: u64, state: &str) -> Event {
        Event {
            time,
            fields: vec![common_lib::EventField::new(
                "playerStateChange",
                common_lib::EventValue::StringValue(state.to_string()),
            )],
        }
    }

    fn duration_of_buffer_after_seek() -> TimeLineOp {
        use common_lib::{CompareOp, EventColumnName, EventPredicate, EventValue};
        let string = |value: &str| EventValue::StringValue(value.to_string());
        TimeLineOp::duration_where(TimeLineOp::and(
            TimeLineOp::and(
                TimeLineOp::TlHasExisted(EventPredicate::equals(
                    "playerStateChange",
                    string("play"),
                )),
                !TimeLineOp::TlHasExistedWithin {
                    predicate: EventPredicate::equals("playerStateChange", string("seek")),
                    within: 5,
                },
            ),
            TimeLineOp::compare(
                CompareOp::EqualTo,
                TimeLineOp::TlLatestEventToState(EventColumnName::new("playerStateChange")),
                string("buffer"),
            ),
        ))
    }
}
