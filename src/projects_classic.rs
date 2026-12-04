//! Projects (classic): the original project boards, made of columns of cards.
//!
//! github.com has retired them, but GitHub Enterprise Server still has them,
//! for organizations and for individual repositories. They only exist in the
//! REST API. Each project is stored with its `columns`, and each column with
//! its `cards` (archived ones included).

use {
    crate::{
        Context,
        github::{GitHub, unavailable_status},
    },
    anyhow::{Context as _, Result},
    serde_json::Value,
};

/// The media type that unlocked this API while it was in preview. Older
/// servers require it; newer ones accept it and answer as usual.
const ACCEPT: &str = "application/vnd.github.inertia-preview+json";

pub enum Outcome {
    Fetched(Vec<Value>),
    /// Why there is nothing to store.
    Skipped(String),
}

/// Whether to look for classic projects at all: only GitHub Enterprise Server
/// still has them.
pub async fn applicable(ctx: &Context) -> Result<bool> {
    Ok(ctx.github.server().await?.enterprise_server_version.is_some())
}

/// Fetches the projects listed at `list_path` (`orgs/{org}/projects` or
/// `repos/{owner}/{repo}/projects`), with their columns and cards.
///
/// A list the server refuses or does not offer is skipped, not fatal:
/// projects can be switched off for an organization or a repository.
pub async fn fetch(github: &GitHub, list_path: &str) -> Result<Outcome> {
    let mut projects = match github.paginate_as(&format!("{list_path}?state=all"), ACCEPT).await {
        Ok(projects) => projects,
        Err(e) => {
            return match unavailable_status(&e) {
                Some(status @ (404 | 410)) => {
                    Ok(Outcome::Skipped(format!("HTTP {status}: Projects (classic) are switched off here")))
                }
                Some(status) => Ok(Outcome::Skipped(format!("HTTP {status}: not readable with this token"))),
                None => Err(e.context("listing Projects (classic)")),
            };
        }
    };
    for project in &mut projects {
        let id = project["id"].as_u64().context("classic project without an id")?;
        let mut columns = github
            .paginate_as(&format!("projects/{id}/columns"), ACCEPT)
            .await
            .with_context(|| format!("fetching the columns of classic project {id}"))?;
        for column in &mut columns {
            let column_id = column["id"].as_u64().context("classic project column without an id")?;
            let cards = github
                .paginate_as(&format!("projects/columns/{column_id}/cards?archived_state=all"), ACCEPT)
                .await
                .with_context(|| format!("fetching the cards of column {column_id} of classic project {id}"))?;
            column["cards"] = Value::Array(cards);
        }
        project["columns"] = Value::Array(columns);
    }
    Ok(Outcome::Fetched(projects))
}
