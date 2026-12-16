// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
//! Polls a Temporal task queue and runs timeline session and aggregator workflows.
//!
//! `TEMPORAL_ADDRESS` (default `http://127.0.0.1:7233`), `TEMPORAL_NAMESPACE`
//! (default `default`), and `TEMPORAL_TASK_QUEUE` (default `timeline`) must
//! match the dashboard process.
use std::error::Error;
use std::str::FromStr;

use temporalio_client::{Client, ClientOptions, Connection, ConnectionOptions};
use temporalio_sdk::{Runtime, Worker, WorkerOptions};
use timeline_backend::{AggregatorWorkflow, TimelineSessionWorkflow};

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let address = env_or("TEMPORAL_ADDRESS", "http://127.0.0.1:7233");
    let address = if address.starts_with("http://") || address.starts_with("https://") {
        address
    } else {
        format!("http://{address}")
    };
    let namespace = env_or("TEMPORAL_NAMESPACE", "default");
    let task_queue = env_or("TEMPORAL_TASK_QUEUE", "timeline");

    let runtime = Runtime::from_current_tokio(Default::default())?;
    let url = temporalio_client::Url::from_str(&address)?;
    let connection = Connection::connect(ConnectionOptions::new(url).build()).await?;
    let client = Client::new(connection, ClientOptions::new(namespace).build())?;
    let options = WorkerOptions::new(task_queue.clone())
        .register_workflow::<TimelineSessionWorkflow>()?
        .register_workflow::<AggregatorWorkflow>()?
        .build();
    eprintln!("timeline temporal worker polling {task_queue} at {address}");
    Worker::new(&runtime, client, options)?.run().await?;
    Ok(())
}
