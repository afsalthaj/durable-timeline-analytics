// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
//! Client for a Temporal server. The worker in `timeline-temporal-worker`
//! executes [`crate::workflow`] on `TEMPORAL_TASK_QUEUE`.
use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::Mutex;

use common_lib::{
    AgentName, AggregationConfig, AggregationResult, Event, InitializeResult, MetricName,
    SessionId, StatePoint, TimeLineOp,
};
use temporalio_client::{
    Client, ClientOptions, Connection, ConnectionOptions, WorkflowExecuteUpdateOptions,
    WorkflowIdConflictPolicy, WorkflowQueryOptions, WorkflowStartOptions,
};
use temporalio_sdk::Runtime;

use crate::graph::{PointQuery, RecordedIngest, SessionWorkflowInput};
use crate::workflow::{AggregatorCommand, AggregatorWorkflow, TimelineSessionWorkflow};
use crate::BackendError;

pub struct ClusterTemporal {
    runtime: tokio::runtime::Runtime,
    /// Owns the Temporal core runtime the client was built on.
    #[allow(dead_code)]
    temporal: Runtime,
    client: Client,
    task_queue: String,
    routes: Mutex<BTreeMap<AgentName, SessionRoute>>,
    aggregators: Mutex<BTreeMap<AgentName, AgentName>>,
}

struct SessionRoute {
    workflow_id: String,
}

impl ClusterTemporal {
    pub fn connect(address: &str, namespace: &str, task_queue: &str) -> Result<Self, BackendError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|error| BackendError::new(format!("temporal tokio runtime: {error}")))?;
        let address = normalize_address(address);
        let task_queue = task_queue.to_string();
        let namespace = namespace.to_string();
        let (temporal, client) = runtime.block_on(async {
            let temporal = Runtime::from_current_tokio(Default::default())
                .map_err(|error| BackendError::new(format!("temporal runtime: {error}")))?;
            let url = temporalio_client::Url::from_str(&address).map_err(|error| {
                BackendError::new(format!("temporal address {address}: {error}"))
            })?;
            let connection = Connection::connect(ConnectionOptions::new(url).build())
                .await
                .map_err(|error| {
                    BackendError::new(format!("temporal connect {address}: {error}"))
                })?;
            let client = Client::new(connection, ClientOptions::new(namespace).build())
                .map_err(|error| BackendError::new(format!("temporal client: {error}")))?;
            Ok::<_, BackendError>((temporal, client))
        })?;
        Ok(ClusterTemporal {
            runtime,
            temporal,
            client,
            task_queue,
            routes: Mutex::new(BTreeMap::new()),
            aggregators: Mutex::new(BTreeMap::new()),
        })
    }

    pub fn initialize(
        &self,
        session: &SessionId,
        metric: &MetricName,
        timeline: &TimeLineOp,
        aggregation: Option<&AggregationConfig>,
    ) -> Result<InitializeResult, BackendError> {
        let input = SessionWorkflowInput {
            session: session.clone(),
            metric: metric.clone(),
            timeline: timeline.clone(),
            aggregation: aggregation.cloned(),
        };
        let workflow_id = session_workflow_id(session, metric);
        let task_queue = self.task_queue.clone();
        let client = self.client.clone();
        self.runtime.block_on(async {
            let options = WorkflowStartOptions::new(task_queue, workflow_id.clone())
                .id_conflict_policy(WorkflowIdConflictPolicy::UseExisting)
                .build();
            client
                .start_workflow(TimelineSessionWorkflow::run, input, options)
                .await
                .map(|_| ())
                .map_err(|error| {
                    BackendError::new(format!("start temporal session workflow: {error}"))
                })
        })?;
        let (graph, init) = crate::graph::SessionGraph::start(&SessionWorkflowInput {
            session: session.clone(),
            metric: metric.clone(),
            timeline: timeline.clone(),
            aggregation: aggregation.cloned(),
        })?;
        let mut routes = self
            .routes
            .lock()
            .map_err(|_| BackendError::new("temporal route lock is poisoned"))?;
        for name in graph.node_names() {
            routes.insert(
                name,
                SessionRoute {
                    workflow_id: workflow_id.clone(),
                },
            );
        }
        Ok(init)
    }

    pub fn ingest(
        &self,
        session: &SessionId,
        metric: &MetricName,
        leaves: &[AgentName],
        event: &Event,
    ) -> Result<(), BackendError> {
        let workflow_id = session_workflow_id(session, metric);
        let recorded = RecordedIngest {
            leaves: leaves.to_vec(),
            event: event.clone(),
        };
        let client = self.client.clone();
        let contribution = self.runtime.block_on(async {
            let handle = client.get_workflow_handle::<TimelineSessionWorkflow>(workflow_id);
            handle
                .execute_update(
                    TimelineSessionWorkflow::ingest,
                    recorded,
                    WorkflowExecuteUpdateOptions::default(),
                )
                .await
                .map_err(|error| BackendError::new(format!("temporal ingest: {error}")))
        })?;
        if let Some(contribution) = contribution {
            self.report(contribution)?;
        }
        Ok(())
    }

    pub fn leaf_at(
        &self,
        agent: &AgentName,
        time: u64,
    ) -> Result<Option<StatePoint>, BackendError> {
        self.query_point(agent, time, true)
    }

    pub fn derived_at(
        &self,
        agent: &AgentName,
        time: u64,
    ) -> Result<Option<StatePoint>, BackendError> {
        self.query_point(agent, time, false)
    }

    pub fn aggregation(&self, agent: &AgentName) -> Result<AggregationResult, BackendError> {
        self.aggregation_query(agent, None)
    }

    pub fn aggregation_at(
        &self,
        agent: &AgentName,
        time: u64,
    ) -> Result<AggregationResult, BackendError> {
        self.aggregation_query(agent, Some(time))
    }

    fn query_point(
        &self,
        agent: &AgentName,
        time: u64,
        leaf: bool,
    ) -> Result<Option<StatePoint>, BackendError> {
        let routes = self
            .routes
            .lock()
            .map_err(|_| BackendError::new("temporal route lock is poisoned"))?;
        let route = routes.get(agent).ok_or_else(|| {
            BackendError::new(format!(
                "{agent} is not initialized on this temporal client"
            ))
        })?;
        let workflow_id = route.workflow_id.clone();
        drop(routes);
        let query = PointQuery {
            agent: agent.clone(),
            time,
        };
        let client = self.client.clone();
        self.runtime.block_on(async {
            let handle = client.get_workflow_handle::<TimelineSessionWorkflow>(workflow_id);
            let result = if leaf {
                handle
                    .query(
                        TimelineSessionWorkflow::leaf_at,
                        query,
                        WorkflowQueryOptions::default(),
                    )
                    .await
            } else {
                handle
                    .query(
                        TimelineSessionWorkflow::derived_at,
                        query,
                        WorkflowQueryOptions::default(),
                    )
                    .await
            };
            result.map_err(|error| BackendError::new(format!("temporal query: {error}")))
        })
    }

    fn report(&self, contribution: crate::graph::SessionContribution) -> Result<(), BackendError> {
        let mut aggregators = self
            .aggregators
            .lock()
            .map_err(|_| BackendError::new("temporal aggregator lock is poisoned"))?;
        let previous = aggregators.insert(
            contribution.session.clone(),
            contribution.aggregator.clone(),
        );
        let remove_from = previous.filter(|name| name != &contribution.aggregator);
        drop(aggregators);
        if let Some(previous) = remove_from {
            self.aggregator_command(
                &previous,
                AggregatorCommand::Remove {
                    session: contribution.session.clone(),
                },
            )?;
        }
        self.aggregator_command(
            &contribution.aggregator,
            AggregatorCommand::Report(contribution.report),
        )
    }

    fn aggregator_command(
        &self,
        name: &AgentName,
        command: AggregatorCommand,
    ) -> Result<(), BackendError> {
        let workflow_id = name.as_str().to_string();
        let task_queue = self.task_queue.clone();
        let client = self.client.clone();
        self.runtime.block_on(async {
            let options = WorkflowStartOptions::new(task_queue, workflow_id.clone())
                .id_conflict_policy(WorkflowIdConflictPolicy::UseExisting)
                .build();
            client
                .start_workflow(AggregatorWorkflow::run, workflow_id.clone(), options)
                .await
                .map_err(|error| {
                    BackendError::new(format!("start aggregator workflow: {error}"))
                })?;
            let handle = client.get_workflow_handle::<AggregatorWorkflow>(workflow_id);
            handle
                .execute_update(
                    AggregatorWorkflow::apply,
                    command,
                    WorkflowExecuteUpdateOptions::default(),
                )
                .await
                .map(|_| ())
                .map_err(|error| BackendError::new(format!("temporal aggregation: {error}")))
        })
    }

    fn aggregation_query(
        &self,
        agent: &AgentName,
        time: Option<u64>,
    ) -> Result<AggregationResult, BackendError> {
        let client = self.client.clone();
        let workflow_id = agent.as_str().to_string();
        self.runtime.block_on(async {
            let handle = client.get_workflow_handle::<AggregatorWorkflow>(workflow_id);
            handle
                .query(
                    AggregatorWorkflow::result,
                    time,
                    WorkflowQueryOptions::default(),
                )
                .await
                .map_err(|error| BackendError::new(format!("temporal aggregation query: {error}")))
        })
    }
}

impl Drop for ClusterTemporal {
    fn drop(&mut self) {
        // The Temporal runtime is tied to this client. Dropping the field is enough.
        let _ = &self.temporal;
    }
}

pub fn session_workflow_id(session: &SessionId, metric: &MetricName) -> String {
    format!("session:{session}:{metric}")
}

fn normalize_address(address: &str) -> String {
    if address.starts_with("http://") || address.starts_with("https://") {
        address.to_string()
    } else {
        format!("http://{address}")
    }
}
