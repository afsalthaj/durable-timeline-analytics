# Design notes

Long-form timeline design: CIRR, architecture, Golem and Temporal backends, production, scale, compute reuse.
Index: [docs/](README.md). Landing page: [README.md](../README.md).

---

# Durable Timeline Analytics for Data Engineering

Inspired by [TimeLine Analytics](https://www.cidrdb.org/cidr2023/papers/p22-milner.pdf) and its extensions. The default runtime is [Golem](https://learn.golem.cloud), a durable execution engine. The same `SessionGraph` can also run on Temporal.

Watch the talk from Afsal at [LambdaConf 2024 (Estes Park, Colorado)](https://www.youtube.com/watch?v=9WjUBOfgriY), or see the [presentation slides](https://github.com/afsalthaj/golem-timeline-presentation/blob/main/presentation_last.pdf).

## Management UI

![Dashboard overview](../images/dashboard.png)

### Deploy a Metric

![Deploy a metric](../images/deploy.png)

### Computation Graph

![Computation graph](../images/graph.png)

### Computation Streaming

![Computation streaming](../images/progress.png)

![Player state timelines](../images/live.png)

## Timeline Query DSL

A text-based DSL for expressing temporal analytics over event streams. Write a query, deploy it,
and the system materializes a live computation graph that processes events in real time.
On Golem that graph is one durable agent per node. On Temporal it is one workflow per
session and metric.

### CIRR — Connection Induced Rebuffering Ratio

A user is experiencing connection-induced rebuffering when:
1. They started playing at some point (`has_existed`)
2. There was no recent seek event (`!has_existed_within` — rules out seek-induced buffering)
3. The current player state is `"buffer"` (`latest_event_to_state == "buffer"`)

All three must be true simultaneously, and we measure how long that condition holds.

```javascript
duration_where(
  has_existed(playerStateChange == "play")
  && !has_existed_within(playerStateChange == "seek", 5)
  && latest_event_to_state(playerStateChange) == "buffer"
)
```

With cross-session aggregation per CDN:

```javascript
duration_where(
  has_existed(playerStateChange == "play")
  && !has_existed_within(playerStateChange == "seek", 5)
  && latest_event_to_state(playerStateChange) == "buffer"
) | aggregate(group_by(cdn), count, sum, avg)
```

Any sub-expression can take `.describe("…")`. The caption is display-only — it does not create an agent — and is what the dashboard shows for that node. Without it, the graph falls back to the default gloss.

```javascript
has_existed(playerStateChange == "play").describe("has the user ever played")
```


## A visual model of the above DSL logic

### Actual timeline

```text
      |
seek  |                   seek
      |
buffer|                               ---(buffer)---
play  |         ---(play)--
t ---------------------------------------------->
                t1        t2          t3          t10
```

#### TLHasExisted(play)

```text
     (play)--------------------------------------
-----t1
```

#### Not TLHasExistedWithin(seek, 5sec)

```text
t1----------               t7-------------

           t2---(seek+5)---t7
```

#### Latest state is buffer (TLLatestEventToState)

```text
            t3-------------(buffer)

-------------
t1          t3
```

#### And all of it

```text
                    t7--------t10

t1------t2----------t7
```

#### TLDurationWhere

```text
3sec                            /
2sec                          /
1sec                        /
0sec----------------------/
                          t7  t8 t9 t10
```

Summary of the timeline above:

> The user started playing at some point, then performed a seek. We extend that seek
> by a configurable 5 seconds. Even after that window, 3 seconds of buffering remain —
> so this buffering is unlikely to be seek-induced, and contributes to connection-induced
> rebuffering.

## More examples

**Time spent idle per region:**
```javascript
duration_in_cur_state(
  latest_event_to_state(status) == "idle"
) | aggregate(group_by(region), count, avg, max)
```

**Credit card location anomaly — location changed too quickly:**

```javascript
duration_in_cur_state(
  latest_event_to_state(location)
) < 600
```

If the cardholder has been at the current location for less than 600 seconds,
the location just changed — flag it as a potential anomaly (e.g., New York → London in 10 minutes).

**User engaged: played and never errored:**
```javascript
has_existed(playerStateChange == "play") && !has_existed(error == "fatal")
```

## Quick Start — CIRR Demo

Run the full CIRR pipeline end-to-end with a single command. Requires Docker (for Kafka), Rust ≥ 1.94 with the `wasm32-wasip2` target, and [Golem CLI 1.6.3+](https://github.com/golemcloud/golem/releases/tag/v1.6.3).

```shell
cargo make demo
```

This will:
1. Start a local Golem server and Kafka broker
2. Build and deploy the timeline WASM component
3. Publish playback events for 9 sessions (`sess-0` … `sess-8`) across 3 CDNs (akamai, cloudfront, fastly)
4. Open a dashboard at **http://localhost:3000** (set `DASHBOARD_PORT` to use another port)

Deploy the `cirr` metric on the dashboard so the feeder initializes those sessions and routes events.

### Sub-computation results and their progress for debuggability

The CIRR expression compiles into **8 nodes per session and metric**. Deploy the metric as `cirr`. On Golem each node is a durable agent named `{session}-cirr-{operation}-{n}`. On Temporal those same names are keys inside workflow `session:{session}:cirr`. The **Computation Progress** tab in the dashboard lets you query every sub-computation's result and its progress at any point in time:

```
duration-where-1         ← root: cumulative seconds where CIRR is true
and-2                    ← all 3 conditions combined
and-3                    ← has-existed ∧ ¬has-existed-within
has-existed-4            ← LEAF: has playerStateChange == "play" ever occurred?
not-5                    ← negation of has-existed-within-6
has-existed-within-6     ← LEAF: was there a seek within the last 5 time units?
equal-to-7               ← is the current player state "buffer"?
latest-event-to-state-8  ← LEAF: what is the latest playerStateChange value?
```

For session `sess-0` those suffixes become `sess-0-cirr-duration-where-1`, `sess-0-cirr-has-existed-4`, and so on. The number is the node's pre-order position in the tree (root = 1).

Once the demo is running and the dashboard is open at http://localhost:3000:

1. Click the **Deploy Metric** tab and deploy `cirr` with the CIRR expression
2. Click the **Computation Progress** tab, select `cirr`, and click the **`sess-0`** preset
3. Set query time to **250** and click **Snapshot**

You'll immediately see every sub-computation's result:

- **latest-event-to-state-8** (leaf) shows `"buffer"` — the latest `playerStateChange` value
- **has-existed-4** (leaf) shows `true` — "play" has existed at some point
- **has-existed-within-6** (leaf) shows `false` — no seek event within the last 5 time units
- **not-5** (derived) shows `true` — negation of has-existed-within-6 (¬false = true)
- **equal-to-7** (derived) shows `true` — latest state equals "buffer"
- **and-3** (derived) shows `true` — has_existed ∧ ¬has_existed_within
- **and-2** (derived) shows `true` — all three CIRR conditions are met
- **duration-where-1** (root) shows the cumulative rebuffering duration in seconds

Try changing the query time to **120** (before the buffer event) and clicking again — you'll see how the sub-computations differ.

- **Leaf nodes** (green) hold raw state computed from ingested events
- **Derived nodes** (blue) hold recomputed results from their children

On Golem each result is a local point-in-time lookup (~10ms per agent invoke) — no cascading RPC. The push cascade has already propagated all changes upward. On Temporal the same read is a workflow query on `session:sess-0:cirr`; the worker replays that session's recorded events, then looks up the node at time *t*.

### Viewing aggregation results

Once you've seen the per-session sub-computations, switch to aggregated metrics:

1. Click the **Live Dashboard** tab
2. Click **`aggregator-cirr-cdn-akamai`** — results appear immediately

The metrics show cross-session totals for all 3 akamai sessions:
- **Count** = 3 (three sessions on this CDN)
- **Sum** — total CIRR rebuffering duration (seconds) across all 3 sessions
- **Avg** — average CIRR per session (sum ÷ 3)

Click **`aggregator-cirr-cdn-cloudfront`** or **`aggregator-cirr-cdn-fastly`** to compare CDNs.

### Cleanup

Press `Ctrl+C` to stop the dashboard. The demo script automatically stops Golem and Kafka.

## Overview

This project merges the TimeLine DSL — a composable language for temporal analytics over event
streams — with a durable runtime. The default runtime is Golem: each node in a timeline expression
maps to a durable Golem agent (worker). The same `SessionGraph` can also run on Temporal, as one
workflow per session and metric. The graph math is the same on both backends. What changes is where
the graph lives and how an event moves through it.

On Golem the architecture is **fully push-based**: leaf nodes ingest events and push state changes
upward through the agent tree. Derived nodes recompute incrementally on each notification and
cascade changes to their parents. Point-in-time queries are local lookups on precomputed state —
no cascading RPC at query time.

On Temporal the same push happens in process during a workflow update. A point-in-time query
replays that session's recorded events, then looks up the node at time *t*.

### Architecture

A CIRR timeline for session `sess-42` and metric `cirr` has eight nodes. Names come from
`TimeLineOp::numbered_nodes()` (pre-order depth-first, root = 1) and `AgentName::for_node`:
`{session}-{metric}-{operation}-{n}`. The number is tree position. Examples:
`sess-42-cirr-duration-where-1`, `sess-42-cirr-has-existed-4`. The driver is
`TimelineDriver("sess-42")`. The aggregator is `aggregator-cirr-cdn-akamai`.

On Golem each of those node names is a durable agent. On Temporal the node names are keys inside
workflow `session:sess-42:cirr`; only the aggregator name is a Temporal workflow id.

#### Golem: one agent per clause

```mermaid
flowchart TD
    kafka["Kafka event for sess-42"] --> feeder["Dashboard feeder"]
    feeder --> init["TimelineDriver sess-42<br/>spawns one agent per tree node"]
    init --> leaf["add_event on each matching leaf<br/>sess-42-cirr-has-existed-4"]
    leaf --> push["Leaf RPC to parent<br/>on_child_state_changed"]
    push --> root["Cascade continues node by node<br/>until duration-where-1"]
    root --> agg["Root RPC to aggregator agent<br/>aggregator-cirr-cdn-akamai"]
    dash["Dashboard"] --> query["get_leaf_result / get_derived_result<br/>on that one agent"]
```

The driver walks the DSL tree, spawns the agents, and wires each node's `ParentRef`. The root
gets an `AggregationTarget` (`metric` plus `AggregationConfig`). Leaves ingest events. Derived
nodes receive `on_child_state_changed`, recompute, and push to their parent. The root reports
its latest `SessionReport` to the aggregator.

#### Temporal: one workflow per session and metric

```mermaid
flowchart TD
    kafka["Kafka event<br/>key = playback session id<br/>payload = player event"] --> feeder["Dashboard feeder"]
    feeder --> first{"First event for this<br/>session + metric?"}
    first -->|yes| start["Start workflow<br/>id = session:sess-42:cirr"]
    first -->|no| ingest
    start --> ingest["Workflow update: ingest<br/>leaves + event"]

    ingest --> history["Session workflow history<br/>input + recorded events"]
    history --> replay["Worker replays SessionGraph<br/>leaf update → parent cascade → root"]
    replay --> contrib{"Root has a value and<br/>a group-by bucket?"}
    contrib -->|yes| agg["Client starts or updates<br/>aggregator workflow<br/>aggregator-cirr-cdn-akamai"]
    contrib -->|no| wait["Workflow stays open"]
    agg --> wait

    dash["Dashboard"] --> q1["Query session workflow<br/>leaf_at / derived_at at time t"]
    dash --> q2["Query aggregator workflow<br/>result / result_at"]
    q1 --> replay
    q2 --> fold["Aggregator folds its<br/>Report / Remove commands"]
```

Initialize starts the session workflow. Ingest is a workflow update. A dashboard read is a
workflow query. The tree for this session and metric lives inside that one workflow.

### Data flow

The node math is the same. The hop that carries an event through the graph depends on the backend.

**Golem path**

1. **Event ingestion** — An event arrives at an `EventProcessor` via `add_event`.
2. **Leaf computation** — The leaf evaluates its operation (e.g., "has `status == error` ever been true?")
   and records the result in its local `StateDynamicsTimeLine`.
3. **Parent notification** — If the state changed, the leaf calls `on_child_state_changed` on its parent
   `TimelineProcessor` (identified by the `ParentRef` wired during initialization).
4. **Derived recomputation** — The `TimelineProcessor` updates its own state and, if changed, pushes
   upward to *its* parent. Boolean `And` / `Or` nodes re-evaluate at every later boundary already
   stored on either child. This cascade continues until the root node is reached.
5. **Aggregator update** — If the root has an `AggregationTarget` and the session's group value is
   known, it sends `report(SessionReport)` to the aggregator for that group. A later report from
   the same session replaces the previous value. If the session moves to another group, the root
   first calls `remove_session` on the old aggregator. The aggregator keeps each session's latest
   `SessionValue` (`Fixed`, or `Rising` while a duration is still accumulating). Count, sum, avg,
   min, and max are computed at query time from those latest values. A rising duration includes
   time so far, so a later query can grow without a new event.
6. **Query** — `get_leaf_result(t)` or `get_derived_result(t)` performs a local point lookup on the
   precomputed state. Duration nodes keep climbing and flat stretches in `duration_segments`, so a
   past query returns the duration that had accumulated by that time. No RPC cascade is needed.

**Temporal path**

1. **Initialize** — Start `TimelineSessionWorkflow` with id `session:{session}:{metric}`.
2. **Ingest** — One workflow update carrying `{ leaves, event }`. The worker appends the event and
   rebuilds the in-memory graph by replaying every recorded event. Leaves, parents, and the root
   run in process.
3. **Aggregator update** — If the update returns a `SessionContribution`, the Temporal client
   starts or updates the aggregator workflow with `Report`. If the session moved groups, the
   client first sends `Remove` to the old aggregator.
4. **Query** — A node read is a workflow query (`leaf_at` / `derived_at`) on the session workflow.
   An aggregate read is a query (`result` / `result_at`) on the aggregator workflow.

### Backends: Golem and Temporal

The unique selling point is the timeline language and the live graph it compiles into. Golem and
Temporal are runtimes for that graph. `LeafState`, `DerivedState`, and `SessionAggregates` compute
the same timelines on both backends. What changes is where the graph lives and how an event moves
through it.

Set `TIMELINE_BACKEND=golem` (the default) or `TIMELINE_BACKEND=temporal`. Temporal uses
`TEMPORAL_ADDRESS=local` for an in-process host, or a Temporal frontend plus
`timeline-temporal-worker` on `TEMPORAL_TASK_QUEUE`.

#### Golem: one agent per clause

A CIRR timeline for `sess-42` is a small graph of durable WASM agents: driver `sess-42`,
`sess-42-cirr-duration-where-1`, `sess-42-cirr-and-2`, leaves such as
`sess-42-cirr-has-existed-4`, and later `aggregator-cirr-cdn-akamai`. Each agent keeps its own
computed state. A point-in-time read hits that one agent and returns the value it already stored.

```mermaid
flowchart TD
    kafka["Kafka event for sess-42"] --> feeder["Dashboard feeder"]
    feeder --> init["TimelineDriver sess-42<br/>spawns one agent per tree node"]
    init --> leaf["add_event on each matching leaf<br/>sess-42-cirr-has-existed-4"]
    leaf --> push["Leaf RPC to parent<br/>on_child_state_changed"]
    push --> root["Cascade continues node by node<br/>until duration-where-1"]
    root --> agg["Root RPC to aggregator agent<br/>aggregator-cirr-cdn-akamai"]
    dash["Dashboard"] --> query["get_leaf_result / get_derived_result<br/>on that one agent"]
```

1. `TimelineDriver("sess-42").initialize_timeline("cirr", cirr, …)` creates and wires the agents.
2. `EventProcessor("sess-42-cirr-has-existed-4").add_event(event)` updates that leaf.
3. If the leaf state changed, the leaf RPCs its parent with `on_child_state_changed`.
4. Each parent recomputes and RPCs further up.
5. The root, once it has a value and a group, RPCs the aggregator itself.
6. `get_derived_result(250)` on `sess-42-cirr-duration-where-1` is a local lookup on that agent’s
   stored duration segments.

Golem stores the **result**. After an event, each leaf and derived agent has an updated state
timeline. Recovery restores that agent’s state. An idle session stays in storage until the next
event wakes the path that event touches.

#### Temporal: one workflow per session and metric

On Temporal, one playback session plus one metric is one long-running workflow. The workflow ID is
`session:{session}:{metric}`. That workflow stores the metric definition and the list of customer
events. Each new event is a workflow **update**. Each dashboard read is a workflow **query**.

The node names still exist (`sess-42-cirr-has-existed-4` and the rest), as keys inside
`SessionGraph`. The running unit is the session workflow. The aggregator is a second workflow,
`aggregator-cirr-cdn-akamai`, shared across sessions in that bucket.

```mermaid
flowchart TD
    kafka["Kafka event<br/>key = playback session id<br/>payload = player event"] --> feeder["Dashboard feeder"]
    feeder --> first{"First event for this<br/>session + metric?"}
    first -->|yes| start["Start workflow<br/>id = session:sess-42:cirr"]
    first -->|no| ingest
    start --> ingest["Workflow update: ingest<br/>leaves + event"]

    ingest --> history["Session workflow history<br/>input + recorded events"]
    history --> replay["Worker replays SessionGraph<br/>leaf update → parent cascade → root"]
    replay --> contrib{"Root has a value and<br/>a group-by bucket?"}
    contrib -->|yes| agg["Client starts or updates<br/>aggregator workflow<br/>aggregator-cirr-cdn-akamai"]
    contrib -->|no| wait["Workflow stays open"]
    agg --> wait

    dash["Dashboard"] --> q1["Query session workflow<br/>leaf_at / derived_at at time t"]
    dash --> q2["Query aggregator workflow<br/>result / result_at"]
    q1 --> replay
    q2 --> fold["Aggregator folds its<br/>Report / Remove commands"]
```

Take playback `sess-42` and metric `cirr`.

1. **The first customer event arrives.** The feeder sees session `sess-42` on the Kafka key. It
   starts `TimelineSessionWorkflow` with ID `session:sess-42:cirr`. Start uses `UseExisting`, so a
   second start of the same ID attaches to the running workflow. The workflow input is the session,
   metric, timeline DSL, and optional aggregation config. Then `run` waits. The workflow stays open
   for the life of the session.
2. **The same event, and every later event, is an update.** The feeder picks the leaf nodes that
   care about this event and calls the `ingest` update with `{ leaves, event }`. Temporal delivers
   that update to a worker on `TEMPORAL_TASK_QUEUE`. The worker appends the event to the workflow’s
   recorded list and rebuilds the in-memory graph by replaying every event from the start.
3. **Inside that replay, the timeline is evaluated.** `SessionGraph` applies the event to the
   matching leaves. Each leaf change is forwarded to its parent until the root has a new session
   value. The whole tree for this session and metric lives inside this one workflow replay.
4. **If the root can report, the client talks to an aggregator.** The update returns a
   `SessionContribution` when the group-by column value (for example `cdn=akamai`) and the root
   metric value are both known. The Temporal client then starts or updates
   `aggregator-cirr-cdn-akamai` with `Report`. If the session later moves to another bucket, the
   client first sends `Remove` to the old aggregator.
5. **The dashboard reads with queries.** “What was CIRR at t=250?” is a query on
   `session:sess-42:cirr`. The worker replays the same event list and looks up the node at that
   time. “What is the akamai average?” is a query on the aggregator workflow, which folds its
   recorded `Report` / `Remove` commands.
6. **Durability is the history.** If the worker dies, Temporal replays the workflow from its stored
   input and updates. The graph is rebuilt with the same `SessionGraph::replay` code. The current
   `run` method waits on a `finished` flag that nothing sets yet, so session end is not modeled as
   workflow completion.

Temporal stores the **inputs**. The session workflow keeps the metric definition and the list of
ingested events. The aggregator workflow keeps the list of `Report` / `Remove` commands.

#### How the two backends differ

| | Golem | Temporal |
|---|---|---|
| Runtime unit | One durable agent per tree node, plus a driver and an aggregator agent | One workflow per session and metric, plus one aggregator workflow per bucket |
| What is stored | Each agent’s computed state timeline | Session input and recorded events; aggregator command list |
| Event path | Feeder calls `add_event` on each matching leaf; parents are reached by RPC | Feeder sends one `ingest` update; the tree is walked in process during replay |
| Aggregator hop | The root agent RPCs the aggregator | The client updates the aggregator workflow after the session update returns |
| Point-in-time read | Local lookup on that one agent | Replay the session event list, then look up the node at time *t* |
| Idle session | Suspended agent state in storage | Open workflow whose history is the event list |

Golem pays for many small durable agents and RPC hops per event. Temporal pays for one workflow
per session-metric, and each update or query currently replays the session’s event list. The
language, the graph, and the answers are the same.

### How to understand the internal details

The walkthrough below is the **Golem path**, which is the default. The same three steps on
Temporal are: initialize starts workflow `session:{session}:{metric}`, ingest is a workflow
update, and a query is a workflow query. Node names such as `readme-play-state-equal-to-1`
are keys inside that session workflow. The aggregator name `aggregator-play-state-cdn-x` is
a Temporal workflow id.

Use `golem agent invoke` to submit a timeline expression to the driver. Arguments use the
CLI's Rust syntax: struct variants are written `Variant({ field: value })`, newtypes such as
metric names and column names are plain strings, and options are `Some(...)` / `None`.
`initialize_timeline` takes the metric name, the timeline, and the optional aggregation
config. For example, metric `play-state` computing
`latest_event_to_state(playerStateChange) == "play"`, aggregated by `cdn`:

```shell
golem agent invoke 'TimelineDriver("readme")' initialize_timeline \
  '"play-state"' \
  'Compare({ op: EqualTo, timeline: TlLatestEventToState("playerStateChange"), value: StringValue("play") })' \
  'Some({ group_by_column: "cdn", functions: [Count, Sum, Avg] })'
```

The driver spawns and wires the agents and returns their names:

```text
InitializeResult { root_agent: "readme-play-state-equal-to-1", leaf_agents: ["readme-play-state-latest-event-to-state-2"] }
```

Pass `None` instead of the aggregation config to skip aggregation. In Rust code, use
`timeline_client::TimelineClient`, which renders these arguments from the shared
`common_lib` types and decodes results back into them.

On Temporal, initialize starts `session:readme:play-state` with that same metric, timeline,
and aggregation config.

### Feed events

**Golem path.** Send events to the leaf agents returned by `initialize_timeline`:

```shell
golem agent invoke 'EventProcessor("readme-play-state-latest-event-to-state-2")' add_event \
  '{ time: 1, fields: [{ column: "playerStateChange", value: StringValue("play") }, { column: "cdn", value: StringValue("x") }] }'

golem agent invoke 'EventProcessor("readme-play-state-latest-event-to-state-2")' add_event \
  '{ time: 5, fields: [{ column: "playerStateChange", value: StringValue("pause") }, { column: "cdn", value: StringValue("x") }] }'
```

**Temporal path.** The feeder sends one `ingest` update to `session:readme:play-state` with
the matching leaf names and the event. The worker applies the event to those leaves and
walks the tree in process.

### Query results

**Golem path.** Each read hits one agent:

```shell
golem agent invoke 'EventProcessor("readme-play-state-latest-event-to-state-2")' get_leaf_result 3
# Ok(Some(StatePoint { t1: 1, t2: Some(5), value: EventValue::StringValue("play") }))

golem agent invoke 'TimelineProcessor("readme-play-state-equal-to-1")' get_derived_result 6
# Ok(Some(StatePoint { t1: 5, t2: None, value: EventValue::BoolValue(false) }))

golem agent invoke 'Aggregator("aggregator-play-state-cdn-x")' get_aggregation_result
# AggregationResult { count: 1, sum: 0.0, avg: 0.0, min: Some(0.0), max: Some(0.0) }
```

`get_aggregation_result_at` takes an event time and includes durations that are still rising.

**Temporal path.** The same node read is a query on `session:readme:play-state`. The
aggregate read is a query on workflow `aggregator-play-state-cdn-x`.

Add `--format json` for machine-readable output.

## Deploying CIRR at a Streaming Company

This section walks through a realistic end-to-end deployment of CIRR at a hypothetical
streaming platform (think Disney+, Netflix, etc.) where player telemetry events flow through
Pulsar or Kafka. The walkthrough is the **Golem path**. On Temporal the same feeder still
initializes the session and picks the matching leaves; initialize starts
`session:{session}:{metric}`, ingest is a workflow update, and a query is a workflow query.

### End-to-end architecture

```text
┌────────────────┐     ┌───────────────┐      ┌────────────────────────────────────┐
│  Video Players │────▶│  Pulsar/Kafka │────▶ │  Dashboard feeder                  │
│  (millions of  │     │  Topic:       │      │                                    │
│   sessions)    │     │  player-events│      │  1. Extract session_id from msg    │
└────────────────┘     └───────────────┘      │  2. If new session: initialize     │
                                              │     the metric for that session    │
                                              │  3. Route event to matching leaves │
                                              │     "{session}-{metric}-{suffix}"  │
                                              └──────────────┬─────────────────────┘
                                                             │
                                              ┌──────────────▼─────────────────────┐
                                              │     Golem Cloud (K8s)              │
                                              │     or Temporal workflows          │
                                              │                                    │
                                              │  ┌──────────┐    ┌──────────┐      │
                                              │  │  Leaf    │    │  Leaf    │      │
                                              │  │  nodes   │──▶ │ Derived  │──▶ ..│
                                              │  │(per sess │    │  nodes   │      │
                                              │  │ + metric)│    │          │      │
                                              │  └──────────┘    └────┬─────┘      │
                                              │                      │             │
                                              │               ┌──────▼──────┐      │
                                              │               │ Aggregator  │      │
                                              │               │ (per metric │      │
                                              │               │  and group) │      │
                                              │               └─────────────┘      │
                                              └────────────────────────────────────┘
```

The dashboard feeder is a standalone process that bridges Kafka and the selected backend.
On Golem it calls agents. On Temporal, initialize starts the session workflow and ingest is
a workflow update. Here is the event routing logic:

```text
                    ┌──────────────────────────────────────────────────────────────┐
                    │          Dashboard feeder                                    │
                    │                                                              │
                    │  Event arrives from Kafka, key = session id:                 │
                    │  { time: 7,                                                  │
                    │    fields: [{ column: "playerStateChange",                   │
                    │               value: "buffer" }] }                           │
                    │                                                              │
                    │  1. session_id = "sess-42"                                   │
                    │                                                              │
                    │  2. Initialize metric "cirr" for sess-42                     │
                    │     Golem: TimelineDriver("sess-42")                         │
                    │            .initialize_timeline("cirr", cirr, agg)           │
                    │     Temporal: start workflow session:sess-42:cirr            │
                    │                                                              │
                    │  3. Column is "playerStateChange"                            │
                    │     → route to sess-42-cirr-has-existed-4                    │
                    │        AND sess-42-cirr-latest-event-to-state-8              │
                    │                                                              │
                    │     If column were "userAction"                              │
                    │     → route to sess-42-cirr-has-existed-within-6 only        │
                    └────────────┬─────────────────┬───────────────────────────────┘
                                 │                 │
              ┌──────────────────▼───┐   ┌─────────▼─────────────────────────────┐
              │  Leaf node           │   │  Leaf node                            │
              │  "sess-42-cirr-      │   │  "sess-42-cirr-latest-event-to-       │
              │   has-existed-4"     │   │   state-8"                            │
              │  (TlHasExisted)      │   │  (TlLatestEventToState)               │
              └──────────────────────┘   └───────────────────────────────────────┘
```

Note that **one event can fan out to multiple leaves**. A `playerStateChange` event
must reach both `has-existed-4` (which checks "has play ever existed?") and
`latest-event-to-state-8` (which tracks the latest state). The feeder is responsible
for this fan-out.

The dashboard registry derives the routing table from the compiled metric. Names include
the metric so two metrics on one session do not share nodes:

```rust
// Routing table derived once from the registered CIRR metric
fn route_event(session_id: &str, metric: &str, column: &str) -> Vec<String> {
    match column {
        "playerStateChange" => vec![
            format!("{session_id}-{metric}-has-existed-4"),
            format!("{session_id}-{metric}-latest-event-to-state-8"),
        ],
        "userAction" => vec![
            format!("{session_id}-{metric}-has-existed-within-6"),
        ],
        _ => vec![], // unknown column, ignore
    }
}
```

On Golem those names are `EventProcessor` agents and the feeder calls `add_event` on each.
On Temporal the feeder sends one `ingest` update with that leaf list.

### Runtime event flow — Afsal and John watch movies

```text
Timeline: 8 PM Friday

  Afsal starts "The Mandalorian"           John starts "Moana"
  session_id = "afsal-mando-1"             session_id = "john-moana-1"
          │                                         │
          ▼                                         ▼
  ┌─── Kafka Topic: player-events ──────────────────────────────────┐
  │ {sid:"afsal-mando-1", time:1, playerStateChange:"play"}         │
  │ {sid:"john-moana-1",  time:1, playerStateChange:"play"}         │
  │ {sid:"afsal-mando-1", time:5, playerStateChange:"buffer"}       │
  │ {sid:"john-moana-1",  time:3, userAction:"seek"}                │
  │ {sid:"afsal-mando-1", time:7, userAction:"seek"}                │
  │ ...                                                             │
  └──────────────────────────┬──────────────────────────────────────┘
                             │
                      ┌──────▼───────┐
                      │   Feeder     │
                      └──────┬───────┘
                             │
              ┌──────────────┼──────────────┐
              ▼                             ▼
  Afsal's CIRR graph:                          John's CIRR graph:
  afsal-mando-1-cirr-duration-where-1 (root)  john-moana-1-cirr-duration-where-1 (root)
  afsal-mando-1-cirr-and-2                    john-moana-1-cirr-and-2
  ...                                         ...
  afsal-mando-1-cirr-latest-event-to-state-8  john-moana-1-cirr-latest-event-to-state-8
              │                             │
              ▼                             ▼
  ┌─────────────────────────┐   ┌─────────────────────────┐
  │ aggregator-cirr-cdn-a   │   │ aggregator-cirr-cdn-b   │
  │ (Akamai)                │   │ (Cloudfront)            │
  └─────────────────────────┘   └─────────────────────────┘
```

**Golem path.** At any given instant, most of these agents are **suspended** (not in memory).
Only the agents currently processing a push notification are active. When Afsal's
`playerStateChange:"buffer"` event arrives:

1. Feeder calls `add_event` on `afsal-mando-1-cirr-has-existed-4` and `afsal-mando-1-cirr-latest-event-to-state-8`
2. `has-existed-4` wakes (~1ms), evaluates "has play existed?" → yes, pushes `true` to `and-3`, suspends
3. `and-3` wakes (~1ms), evaluates `And(true, ...)` → pushes to `and-2`, suspends
4. ... cascade continues to `duration-where-1` (TlDurationWhere) → reports the latest session value to `aggregator-cirr-cdn-a`
5. Meanwhile, `latest-event-to-state-8` wakes (~1ms), records latest state as `"buffer"`, pushes to `equal-to-7`, suspends
6. `equal-to-7` evaluates `EqualTo("buffer", "buffer")` → `true`, pushes to `and-2`
7. All agents suspend. Total wall time: ~5–10ms. Total agents in memory during this: ~5

All of John's agents remain completely suspended during this — zero cost.

**Temporal path.** Afsal's session is workflow `session:afsal-mando-1:cirr`. The feeder
sends one `ingest` update. The worker replays the recorded events and walks the tree in
process. If the root can report, the client updates aggregator workflow
`aggregator-cirr-cdn-a`. John's session is a separate workflow, `session:john-moana-1:cirr`.
Idle sessions stay as open workflows whose history is the event list.

### Querying results

**Per-session query** — "What is Afsal's CIRR duration right now?"

Golem:

```shell
golem agent invoke 'TimelineProcessor("afsal-mando-1-cirr-duration-where-1")' get_derived_result 100
```

This is a local point lookup on that agent's stored duration segments — no RPC cascade.

Temporal: a query on `session:afsal-mando-1:cirr` that looks up
`afsal-mando-1-cirr-duration-where-1` at time 100 after replaying the session's events.

**Cross-session query** — "What is the average CIRR across all Akamai sessions?"

Golem:

```shell
golem agent invoke 'Aggregator("aggregator-cirr-cdn-a")' get_aggregation_result
```

Temporal: a query on aggregator workflow `aggregator-cirr-cdn-a`.

## TimeLine DSL Operations

| Operation | Type | Description |
|-----------|------|-------------|
| `TlLatestEventToState(col)` | Leaf | Track latest event value for a column as state |
| `TlHasExisted(predicate)` | Leaf | Has the predicate ever been true? (cumulative OR) |
| `TlHasExistedWithin(predicate, duration)` | Leaf | Has the predicate been true within a time window? |
| `EqualTo(timeline, value)` | Derived | Is the timeline state equal to a constant? |
| `GreaterThan(timeline, value)` | Derived | Is the timeline state greater than a constant? |
| `GreaterThanOrEqual(timeline, value)` | Derived | Is the timeline state ≥ a constant? |
| `LessThan(timeline, value)` | Derived | Is the timeline state less than a constant? |
| `LessThanOrEqual(timeline, value)` | Derived | Is the timeline state ≤ a constant? |
| `And(left, right)` | Derived | Boolean AND of two timelines. Re-evaluates at every later boundary already stored on either child, so a seek window that expires after buffering has started still flips the combination at the expiry time. |
| `Or(left, right)` | Derived | Boolean OR of two timelines. Same later-boundary recheck as `And`. |
| `Not(timeline)` | Derived | Negate a boolean timeline |
| `TlDurationWhere(timeline)` | Derived | Cumulative duration where timeline is true. Stores climbing and flat stretches in `duration_segments`: `Climbing { base, since }` while true, `Flat { value }` while false. A query at time *t* finds the stretch covering *t* and returns the duration accumulated by *t*, including stretches that have since ended. While climbing, a later query includes time so far. |
| `TlDurationInCurState(timeline)` | Derived | Duration in the current state. Starts a new `Climbing { base: 0, since: t }` stretch on every state change. A query at time *t* returns elapsed time in the state that held at *t*. |

## Cross-Session Aggregation

The aggregator enables metrics across multiple independent sessions (e.g., "average CIRR
across all sessions on CDN X"). On Golem it is an `Aggregator` agent named
`aggregator-{metric}-{column}-{value}`. On Temporal the same name is a workflow id. Each
session's root reports to the aggregator of its current group.

**How it works:**

- When the root has a numeric value and the session's group-by value is known, it sends
  `report(SessionReport { session, time, value })`. `value` is `Fixed { value }` or, while a
  duration is still accumulating, `Rising { base, since }`.
- A later report from the same session replaces that session's previous value.
- If the session moves to another group, the root (Golem) or the Temporal client first
  calls `remove_session` / `Remove` on the old aggregator.
- The aggregator stores one latest `SessionValue` per session. Count, sum, avg, min, and max
  are computed at query time from those latest values.
- Duration can still be rising, so a later query includes time so far. `get_aggregation_result`
  uses the latest reported event time. `get_aggregation_result_at(t)` evaluates every session
  at time *t*.
- Query either method to get `{ count, sum, avg, min, max }`.

| Aggregation | Description |
|-------------|-------------|
| `Count` | Number of sessions currently reported in the group |
| `Sum` | Sum of each session's latest value at the query time |
| `Avg` | `sum / count` |
| `Min` | Smallest session value at the query time |
| `Max` | Largest session value at the query time |

## System Design: Capacity Planning at Scale

This section walks through what a production deployment looks like at streaming-platform scale
(e.g., Disney+, Netflix). The numbers below are the **Golem path**: how many agents exist, how
many are actually in memory at any instant, and what the Kubernetes deployment looks like.

On Temporal the unit is one workflow per session and metric, plus one aggregator workflow per
group. Each ingest or query currently replays that session's event list. Idle sessions stay as
open workflows. The session-metric graph lives in that one workflow.

### Agents per session

Consider the full CIRR expression from the examples above:

```text
TlDurationWhere(
  And(
    And(
      TlHasExisted(play),
      Not(TlHasExistedWithin(seek, 5))
    ),
    EqualTo(TlLatestEventToState("playerStateChange"), "buffer")
  )
)
```

On Golem the `TimelineDriver` walks this tree and spawns one agent per node, named
`{session}-{metric}-{operation}-{n}`. On Temporal the same eight nodes live inside
`session:{session}:{metric}`:

```text
                    TlDurationWhere          ← TimelineProcessor
                         │
                        And                  ← TimelineProcessor
                       /   \
                     And    EqualTo          ← TimelineProcessor × 2
                    /   \       \
          TlHasExisted  Not    TlLatestEvent ← EventProcessor, TimelineProcessor, EventProcessor
                         |
              TlHasExistedWithin             ← EventProcessor
```

| Agent type | Count per session and metric |
|---|---|
| EventProcessor (leaf) | 3 |
| TimelineProcessor (derived) | 5 |
| **Total per session and metric** | **8** |

Plus 1 shared aggregator per metric and CDN value (not per session), e.g.
`aggregator-cirr-cdn-akamai`.

### Disney+ / Netflix scale estimate

| Parameter | Estimate |
|---|---|
| Total subscribers | ~150 M |
| Peak concurrent streams | ~10 M |
| Agents per session and metric | 8 |
| **Total agents at peak** | **~80 M** |
| CDNs (aggregator agents) | ~10–50 |

80 million agents sounds enormous — but the critical insight is that **Golem suspends idle agents
to durable storage**. An agent that isn't actively processing is not in memory. It's persisted and
can be resumed on demand.

### How many agents are *actually in memory* at any instant?

When Afsal presses play, an event hits his session's `EventProcessor` leaf. The push cascade
wakes agents one at a time up the tree:

```
t=0ms    EventProcessor (leaf)        ← wakes, processes event, pushes to parent, suspends
t=10ms   TimelineProcessor (And)      ← wakes, recomputes, pushes to parent, suspends
t=20ms   TimelineProcessor (And)      ← wakes, recomputes, pushes to parent, suspends
t=30ms   TimelineProcessor (Duration) ← wakes, recomputes, reports SessionReport, suspends
t=40ms   Aggregator                   ← wakes, stores that session's latest value, suspends
```

Each agent invoke takes **~10ms** (wake + execute + persist + suspend). At any instant, only the
agents *currently processing a push notification* are in memory. The rest — including all agents
for sessions where no events are arriving — are suspended.

**Rough estimate of in-memory agents:**

| Parameter | Value |
|---|---|
| Events per session per minute | ~2–5 (state changes are sparse) |
| Processing time per agent per event | ~10 ms |
| Agents woken per event (cascade depth) | ~5 (for CIRR) |
| Active time per event | ~50 ms total across the chain |
| Peak events/sec across 10M sessions | ~300K–800K events/sec |
| **In-memory agents at any instant** | **~15,000–40,000** |

That is: out of 80M total agents, only tens of thousands are in memory at any moment.
The rest cost nothing beyond durable storage.

### Kubernetes deployment (Golem Cloud)

Golem Cloud runs on Kubernetes. The key resources to size are:

#### Golem worker executor pods

These are the pods that execute agent (worker) code. Each pod hosts many agents concurrently.

| Resource | Estimate | Notes |
|---|---|---|
| Memory per active agent | ~1–5 MB | `StateDynamicsTimeLine` + duration segments + WASM runtime overhead |
| In-memory agents per pod | ~500–2,000 | Depends on pod memory limit |
| Pod memory | 4–8 GB | Standard for worker executor pods |
| **Pods needed (steady state)** | **8–20** | For ~40,000 concurrently active agents |
| Pods needed (burst/headroom) | 20–50 | For event spikes (e.g., popular show premiere) |

#### Durable storage

All 80M suspended agents live in Golem's durable persistence layer (e.g., Redis, blob store, or
Golem's built-in storage). Each suspended agent is a serialized snapshot:

| Resource | Estimate |
|---|---|
| Serialized size per agent | ~0.5–2 KB (state timeline + config) |
| **Total storage at peak** | **~40–160 GB** |

This is modest — a single cloud storage volume handles it comfortably.

#### Network (agent-to-agent RPC)

The push cascade means each event triggers a chain of ~5 agent-to-agent calls. At 500K events/sec:

| Parameter | Value |
|---|---|
| Internal RPC calls/sec | ~2.5M |
| Payload per call | ~100–200 bytes (time + EventValue) |
| **Bandwidth** | ~250–500 MB/s internal |

This is within the capacity of a standard Kubernetes cluster's pod-to-pod network, but worth
monitoring. Golem's worker executor pods colocate agents, so many of these calls are in-process
and never hit the network.

### Scaling scenario walkthrough

**8 PM Friday — a popular new show drops on Disney+ or Netflix:**

1. 2M users start streaming within 5 minutes → 2M new sessions → 16M new agents created.
2. The `TimelineDriver` for each session spawns 8 agents and wires them. This is a burst of
   creation, but each driver runs once and suspends. Golem can spread creation across executor pods.
3. Events start flowing: ~10M events/min across 2M sessions. The push cascade processes each
   event in ~50ms end-to-end (5 agents × ~10ms each). Around ~50,000 agents are in memory at any instant.
4. Each session's root reports its latest value to its CDN's aggregator. With 10 CDNs, each
   aggregator handles ~1M sessions but only processes one `report` call at a time — it replaces
   that session's stored value, so it never becomes a bottleneck.
5. An hour later, 1M users stop watching. Their agents remain suspended in storage but cost
   zero memory and zero compute. They can be resumed if needed for historical queries.

### Potential hurdles

| Challenge | Mitigation |
|---|---|
| **Agent creation burst** (millions of agents at once) | Golem lazy-creates agents on first invocation. The `TimelineDriver` itself can be parallelized across sessions. Rate-limit session initialization if needed. |
| **Storage growth** (80M serialized agents) | Serialized state is small (~1 KB). Implement TTL-based cleanup for completed sessions. Golem's persistence layer supports compaction. |
| **Hot aggregator** (one aggregator per metric and CDN receiving millions of reports) | `report` replaces one session's latest value. Query-time fold is linear in the sessions of that group. If a single CDN has 5M sessions and each emits ~2 events/min, that's ~170K reports/sec to one aggregator. May need sharding (e.g., `aggregator-cirr-cdn-x-shard-0`) for extreme cases. |
| **Cold-start latency** (resuming a suspended agent) | Golem's resume time is ~10ms. For latency-sensitive paths, keep agents warm with periodic heartbeats. |
| **Event ordering across leaves** | The push-based model processes events per-leaf independently. Two leaves in the same session may receive events at different wall-clock times. `And` / `Or` rebuild the combination from both child timelines at every stored boundary, including later expiries already recorded on the other child. |

## Deployment Strategy: One Component, Many Metrics

### The core idea

On the Golem path, the `timeline-core` WASM component is deployed **once** to the Golem cluster.
It contains all four agent types (EventProcessor, TimelineProcessor, TimelineDriver, Aggregator) —
these are general-purpose building blocks, not metric-specific. Every metric expression (CIRR,
Time-to-First-Play, engagement scores, etc.) uses the same deployed component. There is no
per-metric deployment.

On Temporal the same `timeline-core` compute runs inside `timeline-temporal-worker`. A new
metric is still a registry entry. Each session and metric becomes one workflow.

```text
┌────────────────────────────────────────────────────────────────┐
│                     Golem Cluster                              │
│                                                                │
│  timeline-core (1 component, 1 deployment)                     │
│  ┌──────────────────────────────────────────────────────────┐  │
│  │  EventProcessor · TimelineProcessor · Aggregator · Driver│  │
│  └──────────────────────────────────────────────────────────┘  │
│                                                                │
│  Metric: CIRR                    Metric: Time-to-First-Play    │
│  ┌──────────────────────┐       ┌──────────────────────┐       │
│  │ 8 agents per session │       │ 2 agents per session │       │
│  │ sess-42-cirr-...     │       │ sess-42-ttfp-...     │       │
│  └──────────────────────┘       └──────────────────────┘       │
└────────────────────────────────────────────────────────────────┘
```

Two metrics on one session get distinct names because the metric is part of the node name.

### Roles

| Role | Can do | Cannot do |
|---|---|---|
| **Admin** | Deploy/update `timeline-core` to Golem, or run `timeline-temporal-worker`. Manage the cluster, feeders, and Kafka infrastructure. | — |
| **Developer** | Write a metric expression in the DSL. Click "Deploy Metric" to register it. View sub-computation results, session lists, and aggregation data. | Deploy or modify the timeline-core component. |

### What "Deploy Metric" does

When a developer writes a metric and clicks deploy, the system does **not** deploy a new component.
Instead:

1. **Registers the metric expression** — `POST /api/metrics` stores the name, DSL text, parsed
   `TimeLineOp`, and optional `AggregationConfig` (e.g., `group_by(cdn), count, sum, avg`) in
   the dashboard's in-memory registry.

2. **Derives the leaf routing table** — the registry walks the parsed expression to identify which
   nodes are leaves and what each leaf needs from the event stream. For the CIRR metric:
   ```sh
   has-existed-4           → needs events containing "playerStateChange"
   has-existed-within-6    → needs events containing "playerStateChange"
   latest-event-to-state-8 → needs events containing "playerStateChange"
   ```
   This leaf routing table tells the feeder which leaves of that metric should see the event.

3. **Dashboard feeder starts for that metric** — registering a metric starts a Kafka consumer
   task for it, unless one is already running. For every incoming event on a session that task:
   - Initializes the session for this metric on first sight. Golem:
     `TimelineDriver("{session-id}").initialize_timeline(metric, timeline, aggregation)`.
     Temporal: start workflow `session:{session}:{metric}`.
   - Routes the event to the leaves that read its columns, named
     `{session}-{metric}-{suffix}`. Golem calls `add_event` on each matching leaf.
     Temporal sends one `ingest` update with that leaf list.
   - The cascade takes care of the rest — each leaf change moves upward through the derived
     nodes to the root, which reports to the aggregator.

4. **Multiple metrics, same event stream** — each registered metric has its own feeder task.
   If CIRR has 3 leaves and Time-to-First-Play has 1 leaf, each event is handled once per
   metric. Adding a new metric starts another consumer and does not require redeploying the
   component.

### Feeder deployment

The dashboard feeder is the path the demo uses. It lives in the dashboard process, reads the
in-memory registry, initializes sessions, and routes by metric. `GET /api/metrics` lists
registered metrics and their routing tables.

The standalone `kafka-consumer-feeder` binary is a separate Golem helper. It still takes a
hardcoded `LEAF_AGENTS` list and sends every consumed event to every listed leaf. It has no
metric registry of its own.

`initialize_timeline` returns an `InitializeResult` containing the root agent name and all
leaf agent names. A feeder can use that result, or rebuild the same names from
`TimeLineOp::numbered_nodes()` and `AgentName::for_node`.

The dashboard registry is in memory, so a dashboard restart forgets registered metrics until
they are deployed again. An external feeder outside the dashboard process still needs the
metric definition and routing table from somewhere; the dashboard does not publish them to
Kafka.

### End-to-end example: feeder processing events

A concrete example of the CIRR metric with events arriving from Kafka. This is the Golem
path. On Temporal, initialize starts `session:sess-42:cirr` and each event is an `ingest`
update on that workflow.

```text
Feeder startup:
  1. Developer deploys metric "cirr" on the dashboard
  2. Dashboard starts a Kafka consumer for cirr, with the CIRR routing table
  3. Ready to process events

Event stream from Kafka (timeline-events topic):
  event1: {session: "sess-42", time: 100, playerStateChange: "play",  cdn: "akamai"}
  event2: {session: "sess-42", time: 200, playerStateChange: "buffer", cdn: "akamai"}
  event3: {session: "sess-99", time: 100, playerStateChange: "init",  cdn: "fastly"}

Processing event1 (sess-42):
  1. First sight of sess-42 for cirr:
     TimelineDriver("sess-42").initialize_timeline("cirr", cirr, agg_config)
     → Driver spawns 8 agents, wires parent refs
     → Returns InitializeResult:
         root_agent:  "sess-42-cirr-duration-where-1"
         leaf_agents: ["sess-42-cirr-has-existed-4",
                       "sess-42-cirr-has-existed-within-6",
                       "sess-42-cirr-latest-event-to-state-8"]
  2. Sends event to the leaves that read playerStateChange:
       EventProcessor("sess-42-cirr-has-existed-4").add_event(...)
       EventProcessor("sess-42-cirr-has-existed-within-6").add_event(...)
       EventProcessor("sess-42-cirr-latest-event-to-state-8").add_event(...)

Processing event2 (sess-42 again):
  1. Session already initialized in this feeder task
  2. Sends event to the 3 leaves

Processing event3 (sess-99):
  1. New session — initialize_timeline("cirr", ...)
     → Spawns 8 fresh agents named sess-99-cirr-...
  2. Sends event to sess-99's matching leaves
```

### Idempotency — initialize is safe to call repeatedly

On Golem the driver is a durable worker. The first `initialize_timeline` call spawns and
wires agents. A later call with the same operation keeps the accumulated state
(`initialize_leaf` / `initialize_derived` keep state when the operation is unchanged) and
returns the same `InitializeResult`.

The dashboard feeder remembers sessions it has already initialized in that task and skips
the initialize call on later events. Temporal start uses `UseExisting`, so a second start of
`session:{session}:{metric}` attaches to the running workflow.

### Session discovery

There is no separate session registry. Session IDs come from the event stream (e.g., Kafka message
keys). Developers look up a specific session ID to inspect sub-computation results — there is no
need to enumerate all sessions at scale. The developer either knows the session ID they want to
debug, or finds it from application logs / the event stream.

### Metric-level compute reuse

If two developers register the **same metric expression** (identical DSL text after whitespace
normalization), the registry returns the existing metric. They share the same computation.
No new agents or workflows are created — both developers see the same sub-computation
results, the same sessions, and the same aggregation data.

This is metric-level reuse: identical expression = shared graph. Sub-expression reuse across
different metrics (e.g., CIRR and Time-to-First-Play sharing a `has_existed(play)` subtree) is
a [future design goal](#future-design-compute-reuse-across-workflows) documented below.

### Agent naming

Names come from `TimeLineOp::numbered_nodes()` (pre-order depth-first, root = 1) and
`AgentName::for_node` / `AgentName::for_aggregator`:

- Node: `{session}-{metric}-{operation}-{n}`, e.g. `sess-42-cirr-duration-where-1`
- Aggregator: `aggregator-{metric}-{column}-{value}`, e.g. `aggregator-cirr-cdn-akamai`
- Driver: `TimelineDriver` named by session id, e.g. `sess-42`

The number is the node's position in the tree. Two metrics on one session therefore do not
share nodes.

On Golem each node name is a durable agent. On Temporal those strings are keys inside
workflow `session:{session}:{metric}`. Only the aggregator name is a Temporal workflow id.

The developer sees a **template** of all nodes their metric will create per session, with
`{session-id}` as a placeholder. They pick a real session ID to inspect or query.

For the CIRR metric named `cirr`, the full template is:

| Name | Golem agent | Operation | Description |
|---|---|---|---|
| `{session-id}` | `TimelineDriver("{session-id}")` | — | Orchestrator (spawns and wires the metric's agents) |
| `{session-id}-cirr-duration-where-1` | `TimelineProcessor(...)` | duration-where | Root: cumulative CIRR rebuffering seconds |
| `{session-id}-cirr-and-2` | `TimelineProcessor(...)` | and | All 3 conditions combined |
| `{session-id}-cirr-and-3` | `TimelineProcessor(...)` | and | has-existed ∧ ¬has-existed-within |
| `{session-id}-cirr-has-existed-4` | `EventProcessor(...)` | tl-has-existed | Leaf: has play ever occurred? |
| `{session-id}-cirr-not-5` | `TimelineProcessor(...)` | not | ¬has-existed-within(seek, 5) |
| `{session-id}-cirr-has-existed-within-6` | `EventProcessor(...)` | tl-has-existed-within | Leaf: was there a recent seek? |
| `{session-id}-cirr-equal-to-7` | `TimelineProcessor(...)` | equal-to("buffer") | Is current state "buffer"? |
| `{session-id}-cirr-latest-event-to-state-8` | `EventProcessor(...)` | latest-event-to-state | Leaf: latest playerStateChange |
| `aggregator-cirr-cdn-{value}` | `Aggregator(...)` | aggregator | Shared across sessions per CDN value |

For session `sess-42` on CDN `akamai`, the actual names are:
`TimelineDriver("sess-42")`, `sess-42-cirr-duration-where-1`, ...,
`sess-42-cirr-has-existed-4`, ..., `aggregator-cirr-cdn-akamai`.
On Temporal the session workflow id is `session:sess-42:cirr`.

The developer doesn't need to construct these names manually. The dashboard shows:
- The **node template** for their metric (the full table above with business descriptions)
- **Sub-computation results** for any session ID the developer looks up (Computation Progress)
- **Aggregation results** across sessions (Live Dashboard)

### What the developer experience looks like

1. Developer writes a metric in the DSL editor:
   ```js
   duration_where(
     has_existed(playerStateChange == "play")
     && latest_event_to_state(playerStateChange) == "buffer"
   ) | aggregate(group_by(cdn), count, sum, avg)
   ```

2. Clicks **Deploy Metric**. The system registers it, names it (e.g., `buffering-duration`),
   and shows the node template. Full names for session `sess-42` are
   `sess-42-buffering-duration-duration-where-1` and the rest:
   ```js
   duration-where-1        → How long has the condition been true?
   and-2                   → Are both sub-conditions true?
   has-existed-3 (leaf)    → Has the user ever pressed play?
   equal-to-4 "buffer"     → Is the player currently buffering?
   latest-event-to-state-5 → What is the current player state?
   ```

3. Events start flowing. The developer enters a session ID they want to debug
   (e.g., `sess-42` from their application logs) and a query time.

4. Computation Progress shows all sub-computation results for that session at that point in time.
   Live Dashboard shows aggregation results across all sessions.

5. Another developer registers the exact same DSL expression → they see the same metric,
   same sessions, same results. No duplicate computation.

## Future Design: Compute Reuse Across Workflows

### The opportunity

Timeline expressions naturally share sub-expressions. Consider a streaming platform that
runs two workflows for the same session:

```text
Workflow A (CIRR):
  TlDurationWhere(
    And(
      EqualTo(TlLatestEventToState("playerStateChange"), "buffer"),   ← subtree X
      TlHasExisted(playerStateChange == "play")                       ← subtree Y
    )
  )

Workflow B (Time-to-First-Play):
  TlHasExisted(playerStateChange == "play")                           ← same as Y
```

Subtree `Y` is identical in both workflows. Ideally, a single `EventProcessor` agent
computes `Y` once, and both Workflow A's `And` node and Workflow B's root consume its
output. This is **compute reuse** — the agent DAG shares common sub-expressions instead
of duplicating them.

```text
Without reuse (current):              With reuse (future):

  Workflow A        Workflow B           Workflow A        Workflow B
  ┌───────┐         ┌───────┐           ┌───────┐
  │ DurWh │         │       │           │ DurWh │
  └───┬───┘         │       │           └───┬───┘
  ┌───┴───┐         │       │           ┌───┴───┐
  │  And  │         │       │           │  And  │
  └─┬───┬─┘         │       │           └─┬───┬─┘
    │   │           │       │             │   │
  ┌─┴─┐ ┌┴──┐    ┌──┴──┐              ┌─┴─┐ │
  │ X │ │ Y │    │ Y'  │  ← duplicate │ X │ │
  └───┘ └───┘    └─────┘              └───┘ │
                                             │    ┌───────┐
    2 leaves compute Y                       └────┤   Y   ├──── Workflow B root
    same events sent twice                        └───────┘
                                              1 leaf, shared
```

At Disney+ or Netflix scale with 10M sessions and 3 workflows sharing 2 common sub-expressions,
this saves ~20M redundant agents and eliminates duplicate event processing.

### Why it doesn't work today

Three structural limitations prevent compute reuse in the current implementation:

**1. `ParentRef` is singular**

Each node has at most one parent:

```rust
pub struct ParentRef {
    pub agent_name: AgentName,
    pub slot: ChildSlot,
}
```

If `Y` pushes to Workflow A's `And` node, it cannot also push to Workflow B's root.
Sharing requires fan-out to multiple parents.

**2. Agent naming is positional, not content-addressed**

Names come from traversal order and include the metric:

```rust
AgentName::for_node(session, metric, node)
// "{session}-{metric}-{operation}-{n}"
```

Two metrics traversing the same sub-expression `Y` produce different names
(`sess-1-cirr-has-existed-4` vs `sess-1-ttfp-has-existed-1`). There is no way to detect
that they compute the same thing.

**3. Each node keeps a single parent**

`set_parent` stores one `ParentRef`. There is no "add another parent" operation.
Re-initializing with the same operation keeps the node's accumulated state.

### What the fix looks like

```text
                 Current                              Future
          ┌──────────────────┐                ┌──────────────────┐
          │   ParentRef      │                │   Vec<ParentRef> │
          │   (single)       │                │   (fan-out)      │
          └──────────────────┘                └──────────────────┘

          ┌──────────────────┐                ┌──────────────────┐
          │ "{sid}-{metric}- │                │  content-addressed│
          │  {op}-{n}"       │                │  naming (hash of  │
          │  (positional)    │                │  operation + cols)│
          └──────────────────┘                └──────────────────┘

          ┌──────────────────┐                ┌──────────────────┐
          │  set_parent      │                │  add_parent_ref  │
          │  (one ParentRef) │                │  (append)        │
          └──────────────────┘                └──────────────────┘
```

**Step 1: Content-addressed agent names**

Name agents by what they compute, not where they appear in the tree:

```rust
// Instead of: "{sid}-{metric}-has-existed-4"
// Use:        "{sid}-leaf-{hash(TlHasExisted, playerStateChange, play)}"
fn agent_name(session_id: &str, op: &TimeLineOp) -> String {
    let hash = hash_operation(op);  // deterministic hash of the subtree
    format!("{}-{}", session_id, hash)
}
```

Two workflows requesting `TlHasExisted(playerStateChange == "play")` for the same
session produce the same agent name → same agent.

**Step 2: Fan-out parent refs**

```rust
// Before:
pub parent: Option<ParentRef>,

// After:
pub parents: Vec<ParentRef>,
```

`notify_parent` becomes `notify_parents` — iterates over all registered parents:

```rust
async fn notify_parents(parents: &[ParentRef], time: u64, value: EventValue) {
    for parent in parents {
        let mut client = TimelineProcessorClient::get(parent.agent_name.clone());
        client.on_child_state_changed(ChildStateChange {
            slot: parent.slot,
            time,
            value: value.clone(),
            group_by_value: None,
        }).await;
    }
}
```

**Step 3: Idempotent initialization with parent accumulation**

The driver checks if an agent already exists before creating it:

```rust
if agent_exists(&agent_name) {
    // Agent already computing this — just add our parent ref
    add_parent_ref(&agent_name, new_parent_ref).await;
} else {
    // First time — create and initialize
    initialize_leaf(&agent_name, operation).await;
    set_parent(&agent_name, new_parent_ref).await;
}
```

### Trade-offs of compute reuse

| Benefit | Cost |
|---|---|
| Fewer agents (saves memory + storage) | Agent naming becomes content-dependent — harder to debug |
| Less duplicate event processing | Fan-out notifications add latency (serial parent pushes) |
| Fewer events routed by feeder | Cleanup requires reference counting (can't delete a shared agent until all workflows are done) |
| Natural DAG structure | The tree becomes a DAG — cycle detection may be needed for safety |

### Impact at scale

| Metric | Without reuse | With reuse |
|---|---|---|
| Agents per session (3 workflows, 2 shared subtrees) | 24 | 16 |
| Total agents at 10M sessions | 240M | 160M |
| Events processed per input event | 3× (duplicated leaves) | 1× |
| Aggregator report calls | Same | Same |
