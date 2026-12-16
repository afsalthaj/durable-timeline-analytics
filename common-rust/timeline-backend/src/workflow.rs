// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
//! Temporal workflows. History is the event list; each query rebuilds the
//! graph with the same code the local host runs.
use common_lib::{AgentName, AggregationResult};
use temporalio_macros::{workflow, workflow_methods};
use temporalio_sdk::{SyncWorkflowContext, WorkflowContext, WorkflowContextView, WorkflowResult};
use timeline_core::compute::SessionAggregates;
use timeline_core::types::SessionReport;

use crate::graph::{
    PointQuery, RecordedIngest, SessionContribution, SessionGraph, SessionWorkflowInput,
};

#[workflow]
pub struct TimelineSessionWorkflow {
    input: SessionWorkflowInput,
    events: Vec<RecordedIngest>,
    /// Stays false so the workflow remains open for signals and queries.
    finished: bool,
}

#[workflow_methods]
impl TimelineSessionWorkflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, input: SessionWorkflowInput) -> Self {
        TimelineSessionWorkflow {
            input,
            events: Vec::new(),
            finished: false,
        }
    }

    #[run]
    pub async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<()> {
        ctx.wait_condition(|state| state.finished).await?;
        Ok(())
    }

    /// Apply an event and return the root's aggregator contribution, if any.
    #[update]
    pub fn ingest(
        &mut self,
        _ctx: &mut SyncWorkflowContext<Self>,
        recorded: RecordedIngest,
    ) -> Result<Option<SessionContribution>, Box<dyn std::error::Error + Send + Sync>> {
        self.events.push(recorded);
        self.graph()
            .map(|graph| graph.contribution())
            .map_err(|error| Box::new(error) as _)
    }

    #[query]
    pub fn leaf_at(
        &self,
        _ctx: &WorkflowContextView,
        query: PointQuery,
    ) -> Result<Option<common_lib::StatePoint>, Box<dyn std::error::Error + Send + Sync>> {
        self.graph()
            .and_then(|graph| graph.leaf_at(&query.agent, query.time))
            .map_err(|error| Box::new(error) as _)
    }

    #[query]
    pub fn derived_at(
        &self,
        _ctx: &WorkflowContextView,
        query: PointQuery,
    ) -> Result<Option<common_lib::StatePoint>, Box<dyn std::error::Error + Send + Sync>> {
        self.graph()
            .and_then(|graph| graph.derived_at(&query.agent, query.time))
            .map_err(|error| Box::new(error) as _)
    }

    fn graph(&self) -> Result<SessionGraph, crate::BackendError> {
        SessionGraph::replay(&self.input, &self.events)
    }
}

/// One command applied to an aggregator's session map.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum AggregatorCommand {
    Report(SessionReport),
    Remove { session: AgentName },
}

#[workflow]
pub struct AggregatorWorkflow {
    commands: Vec<AggregatorCommand>,
}

#[workflow_methods]
impl AggregatorWorkflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, _name: String) -> Self {
        AggregatorWorkflow {
            commands: Vec::new(),
        }
    }

    #[run]
    pub async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<()> {
        ctx.wait_condition(|state| state.commands.len() == usize::MAX)
            .await?;
        Ok(())
    }

    #[update]
    pub fn apply(
        &mut self,
        _ctx: &mut SyncWorkflowContext<Self>,
        command: AggregatorCommand,
    ) -> AggregationResult {
        self.commands.push(command);
        fold(&self.commands).result()
    }

    #[query]
    pub fn result(&self, _ctx: &WorkflowContextView, time: Option<u64>) -> AggregationResult {
        let folded = fold(&self.commands);
        match time {
            Some(time) => folded.result_at(time),
            None => folded.result(),
        }
    }
}

fn fold(commands: &[AggregatorCommand]) -> SessionAggregates {
    let mut group = SessionAggregates::default();
    for command in commands {
        match command {
            AggregatorCommand::Report(report) => group.report(report.clone()),
            AggregatorCommand::Remove { session } => group.remove(session),
        }
    }
    group
}
