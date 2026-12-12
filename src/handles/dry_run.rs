use std::collections::BTreeMap;

use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};

use super::Workflows;
use crate::config::WorkflowsConfig;
use crate::data::{DryRunData, DryRunResult};
use crate::error::Result;
use crate::models::WorkflowDefinition;
use crate::subjects::{HostModel, WorkflowSubject, host};
use crate::time::Timestamp;

/// A dry run being configured (the PHP `PendingDryRun`).
#[derive(Debug, Clone)]
pub struct PendingDryRun {
    workflows: Workflows,
    data: DryRunData,
}

/// Every path a dry run can take: a result, and its branches where an outcome was assumed.
#[derive(Debug, Clone, PartialEq)]
pub struct DryRunTree {
    /// This walk.
    pub result: DryRunResult,
    /// The node it branches at.
    pub branches_at: Option<String>,
    /// Outcome → the walk taking it, in the step's outcome order.
    pub branches: Vec<(String, DryRunTree)>,
}

impl DryRunTree {
    /// Every leaf walk.
    #[must_use]
    pub fn paths(&self) -> Vec<&DryRunResult> {
        if self.branches.is_empty() {
            return vec![&self.result];
        }
        self.branches.iter().flat_map(|(_, branch)| branch.paths()).collect()
    }

    /// `{result, branches_at, branches}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let branches: Map<String, Value> = self
            .branches
            .iter()
            .map(|(outcome, branch)| (outcome.clone(), branch.to_value()))
            .collect();
        json!({
            "result": self.result.to_value(),
            "branches_at": self.branches_at,
            "branches": crate::models::stored(branches),
        })
    }
}

impl PendingDryRun {
    pub(crate) fn new(
        workflows: Workflows,
        definition: WorkflowDefinition,
        graph: Value,
        version: Option<crate::keys::WorkflowId>,
    ) -> Self {
        let mut data = DryRunData::new(definition, graph);
        data.version_id = version;
        Self { workflows, data }
    }

    /// On `subject`.
    #[must_use]
    pub fn subject<M: WorkflowSubject + Clone>(mut self, subject: &M) -> Self {
        self.data.subject = Some(host(subject.clone()));
        self
    }

    /// On a loaded subject.
    #[must_use]
    pub fn subject_model(mut self, subject: HostModel) -> Self {
        self.data.subject = Some(subject);
        self
    }

    /// On an unsaved subject with these field values.
    #[must_use]
    pub fn sample(mut self, attributes: Map<String, Value>) -> Self {
        self.data.sample = Some(attributes);
        self
    }

    /// With manual input.
    #[must_use]
    pub fn input(mut self, input: Map<String, Value>) -> Self {
        self.data.input = input;
        self
    }

    /// As the event `key` with `payload`.
    #[must_use]
    pub fn event(mut self, key: impl Into<String>, payload: Map<String, Value>) -> Self {
        self.data.event = Some(key.into());
        self.data.payload = payload;
        self
    }

    /// Assumes outcomes (node id → outcome).
    #[must_use]
    pub fn assume(mut self, outcomes: BTreeMap<String, String>) -> Self {
        self.data.assume = outcomes;
        self
    }

    /// At `instant`.
    #[must_use]
    pub const fn at(mut self, instant: Timestamp) -> Self {
        self.data.at = Some(instant);
        self
    }

    /// Logged (or not).
    #[must_use]
    pub const fn log(mut self, log: bool) -> Self {
        self.data.log = Some(log);
        self
    }

    /// Asked by `requester`.
    #[must_use]
    pub fn by(mut self, requester: Option<ModelRef>) -> Self {
        self.data.requester = requester;
        self
    }

    /// Walks once.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::dry_run`](crate::WorkflowsApi::dry_run).
    pub async fn run(&self) -> Result<DryRunResult> {
        self.walk(self.data.assume.clone(), self.data.log).await
    }

    /// Walks every outcome of every assumed step (bounded by `graph.max_nodes` walks).
    ///
    /// # Errors
    ///
    /// As [`run`](Self::run).
    pub async fn explore(&self) -> Result<DryRunTree> {
        let mut budget = WorkflowsConfig::current().graph_max_nodes.get();
        self.branch(self.data.assume.clone(), &mut budget).await
    }

    fn branch<'a>(
        &'a self,
        assume: BTreeMap<String, String>,
        budget: &'a mut i64,
    ) -> crate::calendars::BoxFuture<'a, Result<DryRunTree>> {
        Box::pin(async move {
            *budget -= 1;
            let result = self.walk(assume.clone(), Some(false)).await?;
            let graph = crate::graph::parse(&self.data.graph);
            let catalogue = crate::steps::catalogue().await;
            let path = result.path.clone();
            for step in &path {
                let node = graph.node(&step.node);
                let kind = node.and_then(|node| catalogue.find(&node.kind));
                let (Some(node), Some(kind)) = (node, kind) else {
                    continue;
                };
                if !step.assumed || assume.contains_key(&step.node) {
                    continue;
                }
                let outcomes: Vec<String> = kind
                    .outcomes(&node.config)
                    .into_iter()
                    .map(|outcome| outcome.key)
                    .collect();
                let count = i64::try_from(outcomes.len()).unwrap_or(i64::MAX);
                if outcomes.len() < 2 || *budget < count {
                    continue;
                }
                let mut branches = Vec::new();
                for outcome in outcomes {
                    let mut next = assume.clone();
                    next.insert(step.node.clone(), outcome.clone());
                    branches.push((outcome, self.branch(next, budget).await?));
                }
                return Ok(DryRunTree {
                    result,
                    branches_at: Some(step.node.clone()),
                    branches,
                });
            }
            Ok(DryRunTree {
                result,
                branches_at: None,
                branches: Vec::new(),
            })
        })
    }

    async fn walk(&self, assume: BTreeMap<String, String>, log: Option<bool>) -> Result<DryRunResult> {
        let mut data = self.data.clone();
        data.assume = assume;
        data.log = log;
        self.workflows.api().dry_run(data).await
    }
}
