// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
//! One session's timeline graph. Golem runs this across agents; Temporal runs
//! the same steps inside a workflow. The node math stays in `timeline_core`.
use std::collections::BTreeMap;

use common_lib::{
    AgentName, AggregationConfig, Event, EventColumnName, EventValue, InitializeResult, MetricName,
    SessionId, StatePoint, TimeLineOp,
};
use timeline_core::compute::{ChildUpdate, DerivedState, LeafState};
use timeline_core::plan::{plan_agents, NodeRole};
use timeline_core::types::{ChildSlot, SessionReport};

use crate::BackendError;

/// What a root reports to its aggregator after an event, when it has a group.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SessionContribution {
    pub session: AgentName,
    pub aggregator: AgentName,
    pub report: SessionReport,
}

/// A point-in-time read of one node.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PointQuery {
    pub agent: AgentName,
    pub time: u64,
}

/// One event applied to a specific set of leaves.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RecordedIngest {
    pub leaves: Vec<AgentName>,
    pub event: Event,
}

/// Arguments that open a session workflow.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SessionWorkflowInput {
    pub session: SessionId,
    pub metric: MetricName,
    pub timeline: TimeLineOp,
    pub aggregation: Option<AggregationConfig>,
}

/// In-memory agent graph for one session and one metric.
pub struct SessionGraph {
    root: AgentName,
    leaves: BTreeMap<AgentName, LeafState>,
    derived: BTreeMap<AgentName, DerivedState>,
    parents: BTreeMap<AgentName, ParentLink>,
    group_by: Option<EventColumnName>,
    group_value: Option<EventValue>,
    metric: MetricName,
    group_column: Option<EventColumnName>,
    last_time: u64,
    init: InitializeResult,
}

struct ParentLink {
    agent_name: AgentName,
    slot: ChildSlot,
}

impl SessionGraph {
    pub fn start(input: &SessionWorkflowInput) -> Result<(Self, InitializeResult), BackendError> {
        let plans = plan_agents(&input.session, &input.metric, &input.timeline);
        if plans.is_empty() {
            return Err(BackendError::new("timeline has no nodes"));
        }
        let mut leaves = BTreeMap::new();
        let mut derived = BTreeMap::new();
        let mut parents = BTreeMap::new();
        let mut leaf_agents = Vec::new();
        for plan in &plans {
            if let Some(parent) = &plan.parent {
                parents.insert(
                    plan.agent_name.clone(),
                    ParentLink {
                        agent_name: parent.agent_name.clone(),
                        slot: parent.slot,
                    },
                );
            }
            match &plan.role {
                NodeRole::Leaf(operation) => {
                    leaf_agents.push(plan.agent_name.clone());
                    leaves.insert(plan.agent_name.clone(), LeafState::new(operation.clone()));
                }
                NodeRole::Derived(operation) => {
                    derived.insert(
                        plan.agent_name.clone(),
                        DerivedState::new(operation.clone()),
                    );
                }
            }
        }
        let root = plans
            .first()
            .map(|plan| plan.agent_name.clone())
            .ok_or_else(|| BackendError::new("timeline has no root"))?;
        let init = InitializeResult {
            root_agent: root.clone(),
            leaf_agents,
        };
        let group_column = input
            .aggregation
            .as_ref()
            .map(|config| config.group_by_column.clone());
        Ok((
            SessionGraph {
                root,
                leaves,
                derived,
                parents,
                group_by: group_column.clone(),
                group_value: None,
                metric: input.metric.clone(),
                group_column,
                last_time: 0,
                init: init.clone(),
            },
            init,
        ))
    }

    pub fn agents(&self) -> &InitializeResult {
        &self.init
    }

    /// Every node name, leaves and derived, so a host can route a query.
    pub fn node_names(&self) -> Vec<AgentName> {
        self.leaves
            .keys()
            .cloned()
            .chain(self.derived.keys().cloned())
            .collect()
    }

    /// Rebuild the graph by replaying ingests. Temporal workflows do this from
    /// their recorded history.
    pub fn replay(
        input: &SessionWorkflowInput,
        events: &[RecordedIngest],
    ) -> Result<Self, BackendError> {
        let (mut graph, _) = SessionGraph::start(input)?;
        for recorded in events {
            graph.ingest(&recorded.leaves, &recorded.event)?;
        }
        Ok(graph)
    }

    pub fn ingest(&mut self, leaves: &[AgentName], event: &Event) -> Result<(), BackendError> {
        if let Some(column) = &self.group_by {
            if let Some(value) = event.value_of(column) {
                self.group_value = Some(value.clone());
            }
        }
        self.last_time = self.last_time.max(event.time);
        for leaf in leaves {
            let state = self
                .leaves
                .get_mut(leaf)
                .ok_or_else(|| BackendError::new(format!("unknown leaf {leaf}")))?;
            let changes: Vec<TimedValue> = state
                .ingest(event)
                .into_iter()
                .map(|change| TimedValue {
                    time: change.time,
                    value: change.value,
                })
                .collect();
            let forwarded = self.forward(leaf, changes)?;
            if let Some(time) = forwarded {
                self.last_time = self.last_time.max(time);
            }
        }
        Ok(())
    }

    pub fn leaf_at(
        &self,
        agent: &AgentName,
        time: u64,
    ) -> Result<Option<StatePoint>, BackendError> {
        let state = self
            .leaves
            .get(agent)
            .ok_or_else(|| BackendError::new(format!("{agent} is not a leaf on this session")))?;
        Ok(state.state_at(time))
    }

    pub fn derived_at(
        &self,
        agent: &AgentName,
        time: u64,
    ) -> Result<Option<StatePoint>, BackendError> {
        let state = self.derived.get(agent).ok_or_else(|| {
            BackendError::new(format!("{agent} is not a derived node on this session"))
        })?;
        Ok(state.state_at(time))
    }

    pub fn contribution(&self) -> Option<SessionContribution> {
        let column = self.group_column.as_ref()?;
        let group = self.group_value.clone()?;
        let value = self.derived.get(&self.root)?.session_value()?;
        let aggregator = AgentName::for_aggregator(&self.metric, column, &group);
        Some(SessionContribution {
            session: self.root.clone(),
            aggregator,
            report: SessionReport {
                session: self.root.clone(),
                time: self.last_time,
                value,
            },
        })
    }

    fn forward(
        &mut self,
        from: &AgentName,
        changes: Vec<TimedValue>,
    ) -> Result<Option<u64>, BackendError> {
        let Some(parent) = self.parents.get(from).map(|link| ParentLink {
            agent_name: link.agent_name.clone(),
            slot: link.slot,
        }) else {
            return Ok(changes.last().map(|change| change.time));
        };
        let mut produced = Vec::new();
        let node = self.derived.get_mut(&parent.agent_name).ok_or_else(|| {
            BackendError::new(format!("missing derived node {}", parent.agent_name))
        })?;
        for change in changes {
            for output in node.apply(ChildUpdate {
                slot: parent.slot,
                time: change.time,
                value: change.value,
            }) {
                produced.push(TimedValue {
                    time: output.time,
                    value: output.value,
                });
            }
        }
        self.forward(&parent.agent_name, produced)
    }
}

struct TimedValue {
    time: u64,
    value: EventValue,
}

#[cfg(test)]
mod tests {
    use common_lib::{CompareOp, EventField, EventPredicate, EventValue};

    use super::*;

    fn string(value: &str) -> EventValue {
        EventValue::StringValue(value.to_string())
    }

    fn player(time: u64, state: &str) -> Event {
        Event {
            time,
            fields: vec![EventField::new("playerStateChange", string(state))],
        }
    }

    fn cirr() -> TimeLineOp {
        let play = EventPredicate::equals("playerStateChange", string("play"));
        let seek = EventPredicate::equals("playerStateChange", string("seek"));
        TimeLineOp::duration_where(TimeLineOp::and(
            TimeLineOp::and(
                TimeLineOp::TlHasExisted(play),
                !TimeLineOp::TlHasExistedWithin {
                    predicate: seek,
                    within: 5,
                },
            ),
            TimeLineOp::compare(
                CompareOp::EqualTo,
                TimeLineOp::TlLatestEventToState(common_lib::EventColumnName::new(
                    "playerStateChange",
                )),
                string("buffer"),
            ),
        ))
    }

    fn input(metric: &str, timeline: TimeLineOp) -> SessionWorkflowInput {
        SessionWorkflowInput {
            session: SessionId::new("sess-42"),
            metric: MetricName::new(metric),
            timeline,
            aggregation: None,
        }
    }

    #[test]
    fn buffering_inside_the_seek_window_counts_from_the_expiry() -> Result<(), BackendError> {
        let (mut graph, init) = SessionGraph::start(&input("cirr", cirr()))?;
        let leaves = init.leaf_agents.clone();
        graph.ingest(&leaves, &player(100, "play"))?;
        graph.ingest(&leaves, &player(200, "seek"))?;
        graph.ingest(&leaves, &player(202, "buffer"))?;
        assert_eq!(
            graph
                .derived_at(&init.root_agent, 202)?
                .map(|point| point.value),
            Some(EventValue::IntValue(0))
        );
        assert_eq!(
            graph
                .derived_at(&init.root_agent, 250)?
                .map(|point| point.value),
            Some(EventValue::IntValue(45))
        );
        Ok(())
    }

    #[test]
    fn past_duration_query_is_the_value_at_that_time() -> Result<(), BackendError> {
        let timeline = TimeLineOp::duration_where(TimeLineOp::compare(
            CompareOp::EqualTo,
            TimeLineOp::TlLatestEventToState(common_lib::EventColumnName::new("playerStateChange")),
            string("buffer"),
        ));
        let (mut graph, init) = SessionGraph::start(&input("buffering", timeline))?;
        let leaves = init.leaf_agents.clone();
        graph.ingest(&leaves, &player(200, "buffer"))?;
        graph.ingest(&leaves, &player(300, "play"))?;
        assert_eq!(
            graph
                .derived_at(&init.root_agent, 250)?
                .map(|point| point.value),
            Some(EventValue::IntValue(50))
        );
        assert_eq!(
            graph
                .derived_at(&init.root_agent, 400)?
                .map(|point| point.value),
            Some(EventValue::IntValue(100))
        );
        Ok(())
    }

    #[test]
    fn two_metrics_on_one_session_do_not_share_roots() -> Result<(), BackendError> {
        let timeline =
            TimeLineOp::TlLatestEventToState(common_lib::EventColumnName::new("playerStateChange"));
        let (_left, left_init) = SessionGraph::start(&input("cirr", timeline.clone()))?;
        let (_right, right_init) = SessionGraph::start(&input("idle", timeline))?;
        assert_ne!(left_init.root_agent, right_init.root_agent);
        assert!(left_init.root_agent.as_str().contains("-cirr-"));
        assert!(right_init.root_agent.as_str().contains("-idle-"));
        Ok(())
    }
}
