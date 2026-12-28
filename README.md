# Durable Timeline Analytics

A metric language for **what is true over time**, not just what happened in a window.

[Talk from Afsal Thaj](https://www.youtube.com/watch?v=9WjUBOfgriY)

Streaming engines are built for window aggregates: counts, sums, profiles. Flink, Spark, Kafka Streams, PySpark, and the in-house stacks built on them all do this well. They are weaker at the questions video-streaming and finance / risk-ops teams actually write down:

**Video streaming.** Has play ever started, was there *no* seek in the last 5 seconds, and is the player *currently* buffering — and **for how long** has that been true?

**Finance.** Has this card ever been used present, was there *no* successful PIN in the last 60 seconds, and is the merchant *currently* in a new country — and **for how long** has that been true?

Those are **states of affairs**, not hop windows. This project compiles that sentence into a live computation graph. On the default Golem backend, each clause is its own durable worker. Events push changes up the tree. A query at time *t* is a local lookup — no replay.

Paper: [TimeLine Analytics (CIDR 2023)](https://www.cidrdb.org/cidr2023/papers/p22-milner.pdf). [Slides](https://github.com/afsalthaj/golem-timeline-presentation/blob/main/presentation_last.pdf). Runtime: [Golem](https://learn.golem.cloud) 1.6.

![Dashboard](images/dashboard.png)

## Get your hands dirty

```shell
cargo make demo
```

Docker, Rust ≥ 1.94 (`wasm32-wasip2`), and [Golem CLI 1.6.3+](https://github.com/golemcloud/golem/releases/tag/v1.6.3). That's it.

It starts Golem and Kafka, deploys CIRR across three CDNs, feeds playback events, and opens the dashboard at http://localhost:3000 (or the next free port). Then try:

- **Computation Progress** → `cirr` → `sess-0` → **Snapshot** at `120` — each clause’s value at that instant
- **▶ Live** — the same clauses as a step line over time
- The aggregate view — count / sum / avg by CDN (akamai, cloudfront, fastly)

```shell
cargo test --workspace   # unit tests
cargo make test          # integration (local Golem + Kafka)
```

## Why this, if you already have a stream engine

| What you have today | What this adds |
|---|---|
| Windows + group-by aggregates | Predicates over **history and current state**, composed with `&&` / `\|\|` / `!` |
| Accurate counts over long windows | **Duration** — how long a condition has held, including right now |
| Opaque job graphs | Every sub-expression is queryable (why is CIRR 3s? because seek expired and state is `buffer`) |
| Always-on executors | Idle sessions cost **storage**. On Golem, memory is for events in flight. On Temporal, an idle session stays an open workflow |

It sits next to Kafka / Pulsar and your existing engine. It does not replace window aggregates. It computes the temporal conditions those aggregates cannot express cleanly.

## Unique selling point

The product is the **timeline language** and the **live graph** it compiles into. Golem and Temporal are runtimes for that graph.

Write a temporal condition. Get a live, inspectable, point-in-time answer per session, and a group aggregate across sessions, without turning that condition into a custom stream job.

- **The metric is the sentence.** A new CIRR or fraud rule is a DSL string, not a new Flink job or a new binary.
- **Every clause stays queryable.** “Why is CIRR 3 seconds at t=250?” is answered by reading each node: play has existed, the seek window has expired, state is `buffer`, duration is climbing.
- **Duration includes right now.** If buffering started at 200 and you query at 250, the answer is 50 and still rising. A later query at 300 includes the extra 50 without a new event.
- **A read is a lookup of already-computed state** on the Golem path. Events push changes up the tree. A point-in-time query on a node reads that node.
- **Idle sessions cost storage.** A playback with no events in flight does not need to occupy a worker. Memory is for the path an event is touching.

That is the composition of history, recency, current state, and duration, with every clause left inspectable. Golem and Temporal both remember that state; they are the runtimes underneath the graph.

## Write a metric

Connection-induced rebuffering (CIRR): playing has started, the last seek is old enough to ignore, and the player is buffering.

```javascript
duration_where(
  has_existed(playerStateChange == "play")
  && !has_existed_within(playerStateChange == "seek", 5)
  && latest_event_to_state(playerStateChange) == "buffer"
) | aggregate(group_by(cdn), count, sum, avg)
```

Finance — card-present, no recent PIN, merchant in a new country:

```javascript
duration_where(
  has_existed(channel == "present")
  && !has_existed_within(pinResult == "success", 60)
  && latest_event_to_state(merchantCountry) == "FR"
) | aggregate(group_by(issuer), count, sum, avg)
```

Idle time by region:

```javascript
duration_in_cur_state(latest_event_to_state(status) == "idle")
  | aggregate(group_by(region), count, avg, max)
```

Deploy the text. On Golem the system materializes one agent per node, per session and metric, plus one aggregator per group (e.g. CDN). On Temporal the same graph is one workflow per session and metric. Same event stream, many metrics; identical DSL is shared.

![Deploy a metric](images/deploy.png)

## How a query becomes a graph

CIRR is eight nodes. Leaves ingest events. Derived nodes recompute only when a child changes. The root reports a value that can still be *rising* (still buffering) so a later query includes time so far. On Golem each node is a durable worker. On Temporal the eight nodes live in one session workflow.

```
duration-where          how long the condition has been true
  └─ and                all three clauses
       ├─ has-existed           play ever happened?
       ├─ not(has-existed-within)  no recent seek?
       └─ equal-to(buffer)      current state is buffer?
            └─ latest-event-to-state
```

![Computation graph](images/graph.png)

On Golem, point-in-time lookup on any node is local. The push already happened. On Temporal the same read is a workflow query that replays the session history, then looks up time *t*.

![Computation streaming](images/progress.png)

![Player state timelines](images/live.png)

## Scale, briefly

A session with no events costs **storage**. On Golem, idle agents suspend, and an event wakes only the path it touches (~5 workers for CIRR, milliseconds each). Ten million concurrent sessions is tens of millions of agents on disk and tens of thousands in memory. On Temporal each session and metric is one open workflow; ingest and query currently replay that session's event list.

That is the same “always on, bursty, must be correct” regime those engines target — except the unit of work is a **composable temporal expression**, not a sliding-window profile.

## Language

| Operation | Kind | Meaning |
|---|---|---|
| `latest_event_to_state(col)` | Leaf | Current value of a column |
| `has_existed(pred)` | Leaf | Has `pred` ever been true? |
| `has_existed_within(pred, d)` | Leaf | Has `pred` been true in the last `d` time units? |
| `==` `>` `>=` `<` `<=` | Derived | Compare a timeline to a constant |
| `&&` `\|\|` `!` | Derived | Boolean combination |
| `duration_where(expr)` | Derived | Cumulative time `expr` is true |
| `duration_in_cur_state(expr)` | Derived | Time since `expr` last changed |
| `.describe("…")` | Any node | Caption on the computation graph; falls back to the default gloss |
| `\| aggregate(group_by(col), …)` | Root | Count / sum / avg / min / max across sessions |

Agent names: `{session}-{metric}-{operation}-{n}`. Aggregators: `aggregator-{metric}-{column}-{value}`.

## In production

```
players / cards / devices  →  Kafka / Pulsar  →  feeder  →  Golem or Temporal
                                                         leaf → derived → root → aggregator
```

The feeder is a normal consumer. On the first event for a session and metric it initializes that session, then fans the event out to the leaves that read its columns. The WASM component is deployed once; a new metric is a registry entry.

The same graph runs on either durable backend. Set `TIMELINE_BACKEND` for the dashboard:

| `TIMELINE_BACKEND` | What runs the graph |
|---|---|
| `golem` (default) | Golem agents, one worker per node |
| `temporal` with `TEMPORAL_ADDRESS=local` | Temporal workflows hosted in this process |
| `temporal` with `TEMPORAL_ADDRESS=host:7233` | A Temporal server. Also run `timeline-temporal-worker` on `TEMPORAL_TASK_QUEUE` (default `timeline`) |

`TEMPORAL_NAMESPACE` defaults to `default`.

The math is the same on both backends. What changes is where the graph lives.

**Golem** keeps one durable agent per clause. The feeder calls `add_event` on each matching leaf. The leaf RPCs its parent, the cascade continues to the root, and the root RPCs the aggregator. A query hits that one agent.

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

**Temporal** keeps one workflow per session and metric, `session:{session}:{metric}`. The feeder sends one `ingest` update. The worker rebuilds the graph from the recorded events and walks the tree in process. The client then updates a separate aggregator workflow. A query replays that session history, then looks up time *t*.

```mermaid
flowchart TD
    kafka["Kafka event<br/>key = playback session id"] --> feeder["Dashboard feeder"]
    feeder --> start["Start workflow<br/>session:sess-42:cirr"]
    start --> ingest["Workflow update: ingest<br/>leaves + event"]
    ingest --> replay["Worker replays SessionGraph<br/>leaf → parent → root"]
    replay --> agg["Client updates aggregator workflow<br/>aggregator-cirr-cdn-akamai"]
    dash["Dashboard"] --> q1["Query session workflow<br/>leaf_at / derived_at at time t"]
    dash --> q2["Query aggregator workflow<br/>result / result_at"]
```

The longer walkthrough, including what the session workflow stores and how a read differs, is in [docs/design.md](docs/design.md#backends-golem-and-temporal).

## Learn more

- **[docs/](docs/README.md)** — CIRR walkthrough, architecture, Golem and Temporal backends, production, scale, compute reuse
- [Open work](ISSUES.md)
- [TimeLine Analytics paper](https://www.cidrdb.org/cidr2023/papers/p22-milner.pdf)
