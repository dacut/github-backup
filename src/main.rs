//! Backs up every repository in a GitHub organization to S3, from github.com,
//! GHE.com or GitHub Enterprise Server.
//!
//! The same binary runs in two modes:
//!
//! * **AWS Lambda** (when `AWS_LAMBDA_RUNTIME_API` is set): each invocation
//!   handles one [`event::Request`]. A Step Functions state machine calls
//!   `plan` once and then fans the returned tasks out, one invocation each.
//! * **Command line** (otherwise): for running a backup, or a single task,
//!   from a workstation. See `--help`.

// The Lambda package is linked by Zig (through cargo-lambda), which prints
// `ignoring deprecated linker optimization setting "1"` about the `-O1` that
// rustc passes to every GNU-style linker for an optimized build. rustc repeats
// whatever the linker prints as a warning. The flag is harmless and neither
// tool offers a way to drop it, so the repeat is silenced for that target only.
#![cfg_attr(all(target_os = "linux", target_env = "gnu"), allow(linker_messages))]

mod attachments;
mod config;
#[cfg(test)]
mod emulator;
mod event;
mod git;
mod github;
mod graphql;
mod metadata;
mod netrc;
mod org;
mod owner;
mod plan;
mod profile;
mod projects_classic;
mod releases;
mod storage;
mod util;

use {
    crate::{
        config::{Config, TokenSource},
        event::{Request, Task, TaskResult},
        github::{GitHub, http_status},
        owner::Owner,
        storage::Storage,
    },
    anyhow::{Context as _, Result},
    clap::{Parser, Subcommand},
    lambda_runtime::{Diagnostic, LambdaEvent, service_fn},
    serde_json::Value,
    std::{path::PathBuf, sync::Arc},
};

/// Everything a task needs to run.
pub struct Context {
    pub config: Config,
    pub github: GitHub,
    pub storage: Storage,
    /// The organization or user being backed up; its login is also in
    /// `config.org`.
    pub owner: Owner,
}

impl Context {
    async fn new(mut config: Config) -> Result<Self> {
        let aws = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
        let token = config.resolve_token(&aws).await?;
        tracing::info!(source = %token.source, "using the GitHub token from");
        let github = GitHub::new(&config, token.value)?;
        let owner = match Owner::look_up(&github, &config.org).await {
            Ok(owner) => owner,
            Err(e) if matches!(token.source, TokenSource::Netrc { .. }) && http_status(&e) == Some(401) => {
                return Err(e.context(format!(
                    "GitHub rejected the token from {}: the password there must be a personal access token, \
                     not an account password",
                    token.source
                )));
            }
            Err(e) => return Err(e),
        };
        config.org = owner.login.clone();
        config.validate()?;
        let storage = Storage::new(&config, &aws)?;
        tracing::info!(account = owner.login, kind = ?owner.kind, location = storage.describe(""), "backing up to");
        Ok(Self {
            config,
            github,
            storage,
            owner,
        })
    }

    /// Runs one backup task to completion.
    pub async fn run_task(&self, task: &Task) -> Result<TaskResult> {
        task.validate()?;
        let started = std::time::Instant::now();
        let started_mark = profile::Mark::now();
        let requests_before = self.github.request_count();
        tracing::info!(task = %task, "starting task");

        let outcome = match task {
            Task::Org => org::backup(self).await,
            Task::Git {
                repo,
            } => git::backup(self, repo).await,
            Task::Metadata {
                repo,
            } => metadata::backup(self, repo).await,
        };

        let elapsed = started.elapsed().as_secs_f64();
        // The process's CPU time; see the profile module for what that covers.
        let cpu_seconds = started_mark.cpu_seconds_to(&profile::Mark::now());
        let requests = self.github.request_count() - requests_before;
        match outcome {
            Ok(mut result) => {
                result.elapsed_seconds = (elapsed * 10.0).round() / 10.0;
                result.github_requests = requests;
                tracing::info!(
                    task = %task,
                    elapsed,
                    cpu_seconds,
                    requests,
                    warnings = result.warnings.len(),
                    "task succeeded"
                );
                Ok(result)
            }
            Err(e) => {
                tracing::error!(task = %task, elapsed, cpu_seconds, requests, error = format!("{e:#}"), "task failed");
                Err(e.context(format!("task {task} failed")))
            }
        }
    }
}

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// GitHub organization, or personal account, to back up [env: GITHUB_ORG]
    #[arg(long, global = true, visible_alias = "user", value_name = "NAME")]
    org: Option<String>,

    /// S3 bucket to write to [env: BACKUP_BUCKET]
    #[arg(long, global = true)]
    bucket: Option<String>,

    /// Key prefix inside the bucket [env: BACKUP_PREFIX]
    #[arg(long, global = true)]
    prefix: Option<String>,

    /// Write to this local directory instead of S3 (for testing and one-off exports)
    #[arg(long, global = true, conflicts_with = "bucket")]
    local_dir: Option<PathBuf>,

    /// GitHub server to back up from, e.g. https://github.example.com for GitHub
    /// Enterprise Server; the API URL is derived from it [env: GITHUB_URL]
    #[arg(long, global = true, value_name = "URL")]
    github_url: Option<String>,

    /// PEM file of extra certificate authorities to trust, for a server with a
    /// certificate from a private CA [env: GITHUB_CA_BUNDLE]
    #[arg(long, global = true, value_name = "FILE")]
    ca_bundle: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List the tasks a full backup consists of
    Plan,
    /// Back up account-level data: for an organization its profile, repository index, members, teams and
    /// projects; for a personal account its profile, repository index and projects
    Org,
    /// Back up one repository's git data: every ref, plus the wiki
    Git {
        repo: String,
    },
    /// Back up one repository's issues, pull requests, discussions, releases, attachments, ...
    Metadata {
        repo: String,
    },
    /// Back up everything for one repository: git and metadata together
    Repo {
        repo: String,
    },
    /// Plan and then run every task in sequence
    All,
}

#[tokio::main]
async fn main() -> Result<()> {
    if std::env::var_os("AWS_LAMBDA_RUNTIME_API").is_some() {
        run_lambda().await
    } else {
        run_cli().await
    }
}

async fn run_lambda() -> Result<()> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(log_filter())
        .with_current_span(false)
        .without_time() // CloudWatch adds its own timestamps
        .init();

    let context = Arc::new(Context::new(Config::from_env()?).await?);
    lambda_runtime::run(service_fn(move |event: LambdaEvent<Value>| {
        let context = context.clone();
        async move { handle(&context, event.payload).await }
    }))
    .await
    .map_err(|e| anyhow::anyhow!("Lambda runtime error: {e}"))
}

/// Handles a single Lambda invocation.
///
/// Failures are reported with a stable error type and the full chain of
/// causes as the message, which is what ends up in the state machine's
/// execution history and in the alert email.
async fn handle(context: &Context, payload: Value) -> Result<Value, Diagnostic> {
    let result: Result<Value> = async {
        let request: Request =
            serde_json::from_value(payload.clone()).with_context(|| format!("unrecognized event: {payload}"))?;
        Ok(match request {
            Request::Plan => serde_json::to_value(plan::plan(context).await?)?,
            Request::Backup(task) => serde_json::to_value(context.run_task(&task).await?)?,
        })
    }
    .await;
    result.map_err(|e| Diagnostic {
        error_type: "BackupError".into(),
        error_message: format!("{e:#}"),
    })
}

async fn run_cli() -> Result<()> {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(log_filter())
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();

    let mut config = Config::from_env_for_cli()?;
    if let Some(org) = cli.org {
        config.org = org;
    }
    if let Some(bucket) = cli.bucket {
        config.bucket = bucket;
    }
    if let Some(prefix) = cli.prefix {
        config.prefix = config::normalize_prefix(&prefix);
    }
    if cli.local_dir.is_some() {
        config.local_dir = cli.local_dir;
    }
    if let Some(url) = cli.github_url {
        config.set_github_url(&url)?;
    }
    if cli.ca_bundle.is_some() {
        config.ca_bundle = cli.ca_bundle;
    }
    config.validate()?;

    let context = Context::new(config).await?;
    let output = match cli.command {
        Command::Plan => serde_json::to_value(plan::plan(&context).await?)?,
        Command::Org => serde_json::to_value(context.run_task(&Task::Org).await?)?,
        Command::Git {
            repo,
        } => serde_json::to_value(
            context
                .run_task(&Task::Git {
                    repo,
                })
                .await?,
        )?,
        Command::Metadata {
            repo,
        } => serde_json::to_value(
            context
                .run_task(&Task::Metadata {
                    repo,
                })
                .await?,
        )?,
        Command::Repo {
            repo,
        } => run_repo(&context, repo).await?,
        Command::All => run_all(&context).await?,
    };
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}

/// Runs every planned task in sequence, carrying on past failures so that one
/// broken repository does not stop the rest from being backed up.
async fn run_all(context: &Context) -> Result<Value> {
    let plan = plan::plan(context).await?;
    let mut outcomes = Vec::new();
    for request in &plan.tasks {
        let Request::Backup(task) = request else {
            continue;
        };
        outcomes.push((task.clone(), context.run_task(task).await));
    }
    report(serde_json::json!({ "org": plan.org }), outcomes)
}

/// Backs up one repository's git data and its metadata. The two run at the
/// same time, as one mostly waits on git and the other on the API, and a
/// failure of one does not stop the other.
async fn run_repo(context: &Context, repo: String) -> Result<Value> {
    let tasks = [
        Task::Git {
            repo: repo.clone(),
        },
        Task::Metadata {
            repo: repo.clone(),
        },
    ];
    let (git, metadata) = tokio::join!(context.run_task(&tasks[0]), context.run_task(&tasks[1]));
    let [git_task, metadata_task] = tasks;
    report(
        serde_json::json!({ "org": context.config.org, "repo": repo }),
        vec![(git_task, git), (metadata_task, metadata)],
    )
}

/// Combines the outcomes of several tasks into one report, added to `header`.
/// If any task failed, the report is printed and an error returned, so that
/// the exit status says so.
fn report(mut header: Value, outcomes: Vec<(Task, Result<TaskResult>)>) -> Result<Value> {
    let total = outcomes.len();
    let mut failed = 0;
    let mut results = Vec::new();
    for (task, outcome) in outcomes {
        match outcome {
            Ok(result) => results.push(serde_json::to_value(result)?),
            Err(e) => {
                failed += 1;
                results.push(serde_json::json!({
                    "task": task,
                    "status": "failed",
                    "error": format!("{e:#}"),
                }));
            }
        }
    }
    header["failed"] = failed.into();
    header["results"] = results.into();
    if failed > 0 {
        println!("{}", serde_json::to_string_pretty(&header)?);
        anyhow::bail!("{failed} of {total} tasks failed");
    }
    Ok(header)
}

fn log_filter() -> tracing_subscriber::EnvFilter {
    tracing_subscriber::EnvFilter::try_from_env("LOG_LEVEL")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"))
}
