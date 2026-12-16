// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
use std::path::PathBuf;

use common_lib::{
    AgentName, AggregationConfig, AggregationResult, Event, InitializeResult, MetricName,
    SessionId, StatePoint, TimeLineOp,
};
use timeline_client::{GolemCli, TimelineClient};

use crate::BackendError;

/// Runs the timeline on Golem agents through the `golem` CLI.
#[derive(Clone)]
pub struct GolemBackend {
    client: TimelineClient,
}

impl GolemBackend {
    pub fn new(app_dir: impl Into<PathBuf>) -> Self {
        GolemBackend {
            client: TimelineClient::new(GolemCli::new(app_dir)),
        }
    }

    pub fn initialize(
        &self,
        session: &SessionId,
        metric: &MetricName,
        timeline: &TimeLineOp,
        aggregation: Option<&AggregationConfig>,
    ) -> Result<InitializeResult, BackendError> {
        self.client
            .initialize_timeline(session, metric, timeline, aggregation)
            .map_err(BackendError::from)
    }

    pub fn ingest(&self, leaves: &[AgentName], event: &Event) -> Result<(), BackendError> {
        for leaf in leaves {
            self.client
                .add_event(leaf, event)
                .map_err(BackendError::from)?;
        }
        Ok(())
    }

    pub fn leaf_at(
        &self,
        agent: &AgentName,
        time: u64,
    ) -> Result<Option<StatePoint>, BackendError> {
        self.client
            .get_leaf_result(agent, time)
            .map_err(BackendError::from)
    }

    pub fn derived_at(
        &self,
        agent: &AgentName,
        time: u64,
    ) -> Result<Option<StatePoint>, BackendError> {
        self.client
            .get_derived_result(agent, time)
            .map_err(BackendError::from)
    }

    pub fn aggregation(&self, agent: &AgentName) -> Result<AggregationResult, BackendError> {
        self.client
            .get_aggregation_result(agent)
            .map_err(BackendError::from)
    }

    pub fn aggregation_at(
        &self,
        agent: &AgentName,
        time: u64,
    ) -> Result<AggregationResult, BackendError> {
        self.client
            .get_aggregation_result_at(agent, time)
            .map_err(BackendError::from)
    }
}
