// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
//! Temporal's workflow model hosted in-process: one durable graph per session,
//! signals are ingests, queries are point-in-time reads. The cluster worker
//! runs the same [`SessionGraph`].
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use common_lib::{
    AgentName, AggregationConfig, AggregationResult, Event, InitializeResult, MetricName,
    SessionId, StatePoint, TimeLineOp,
};
use timeline_core::compute::SessionAggregates;

use crate::graph::{SessionGraph, SessionWorkflowInput};
use crate::BackendError;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SessionKey {
    session: SessionId,
    metric: MetricName,
}

struct SessionRecord {
    graph: SessionGraph,
    previous_aggregator: Option<AgentName>,
}

/// In-process Temporal host. State lives for the life of the process, which is
/// what `TEMPORAL_ADDRESS=local` selects.
#[derive(Clone, Default)]
pub struct LocalTemporal {
    inner: Arc<Mutex<LocalState>>,
}

#[derive(Default)]
struct LocalState {
    sessions: HashMap<SessionKey, SessionRecord>,
    aggregators: BTreeMap<AgentName, SessionAggregates>,
    /// Node name → session that owns it. Queries only carry the node name.
    agents: BTreeMap<AgentName, SessionKey>,
}

impl LocalTemporal {
    pub fn new() -> Self {
        LocalTemporal::default()
    }

    pub fn initialize(
        &self,
        session: &SessionId,
        metric: &MetricName,
        timeline: &TimeLineOp,
        aggregation: Option<&AggregationConfig>,
    ) -> Result<InitializeResult, BackendError> {
        let mut state = self.lock()?;
        let key = SessionKey {
            session: session.clone(),
            metric: metric.clone(),
        };
        if let Some(existing) = state.sessions.get(&key) {
            return Ok(existing.graph.agents().clone());
        }
        let input = SessionWorkflowInput {
            session: session.clone(),
            metric: metric.clone(),
            timeline: timeline.clone(),
            aggregation: aggregation.cloned(),
        };
        let (graph, init) = SessionGraph::start(&input)?;
        for name in graph.node_names() {
            state.agents.insert(name, key.clone());
        }
        state.sessions.insert(
            key,
            SessionRecord {
                graph,
                previous_aggregator: None,
            },
        );
        Ok(init)
    }

    pub fn ingest(
        &self,
        session: &SessionId,
        metric: &MetricName,
        leaves: &[AgentName],
        event: &Event,
    ) -> Result<(), BackendError> {
        let mut state = self.lock()?;
        let key = SessionKey {
            session: session.clone(),
            metric: metric.clone(),
        };
        let (contribution, previous) = {
            let record = state.sessions.get_mut(&key).ok_or_else(|| {
                BackendError::new(format!(
                    "session {session} metric {metric} is not initialized"
                ))
            })?;
            record.graph.ingest(leaves, event)?;
            let contribution = record.graph.contribution();
            let previous = match &contribution {
                Some(contribution)
                    if record.previous_aggregator.as_ref() != Some(&contribution.aggregator) =>
                {
                    let previous = record.previous_aggregator.clone();
                    record.previous_aggregator = Some(contribution.aggregator.clone());
                    previous
                }
                _ => None,
            };
            (contribution, previous)
        };
        if let Some(previous) = previous {
            if let Some(aggregator) = state.aggregators.get_mut(&previous) {
                if let Some(contribution) = &contribution {
                    aggregator.remove(&contribution.session);
                }
            }
        }
        if let Some(contribution) = contribution {
            state
                .aggregators
                .entry(contribution.aggregator)
                .or_default()
                .report(contribution.report);
        }
        Ok(())
    }

    pub fn leaf_at(
        &self,
        agent: &AgentName,
        time: u64,
    ) -> Result<Option<StatePoint>, BackendError> {
        let state = self.lock()?;
        let record = self.record_for_agent(&state, agent)?;
        record.graph.leaf_at(agent, time)
    }

    pub fn derived_at(
        &self,
        agent: &AgentName,
        time: u64,
    ) -> Result<Option<StatePoint>, BackendError> {
        let state = self.lock()?;
        let record = self.record_for_agent(&state, agent)?;
        record.graph.derived_at(agent, time)
    }

    pub fn aggregation(&self, agent: &AgentName) -> Result<AggregationResult, BackendError> {
        let state = self.lock()?;
        Ok(state
            .aggregators
            .get(agent)
            .map(SessionAggregates::result)
            .unwrap_or_else(empty_aggregation))
    }

    pub fn aggregation_at(
        &self,
        agent: &AgentName,
        time: u64,
    ) -> Result<AggregationResult, BackendError> {
        let state = self.lock()?;
        Ok(state
            .aggregators
            .get(agent)
            .map(|group| group.result_at(time))
            .unwrap_or_else(empty_aggregation))
    }

    fn record_for_agent<'a>(
        &self,
        state: &'a LocalState,
        agent: &AgentName,
    ) -> Result<&'a SessionRecord, BackendError> {
        let key = state.agents.get(agent).ok_or_else(|| {
            BackendError::new(format!(
                "{agent} is not initialized on the temporal backend"
            ))
        })?;
        state.sessions.get(key).ok_or_else(|| {
            BackendError::new(format!(
                "{agent} is not initialized on the temporal backend"
            ))
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, LocalState>, BackendError> {
        self.inner
            .lock()
            .map_err(|_| BackendError::new("temporal local state lock is poisoned"))
    }
}

fn empty_aggregation() -> AggregationResult {
    AggregationResult {
        count: 0,
        sum: 0.0,
        avg: 0.0,
        min: None,
        max: None,
    }
}
