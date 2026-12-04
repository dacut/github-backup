//! Whose repositories are being backed up: an organization, or a personal
//! account.
//!
//! The two share the repository endpoints (`repos/{owner}/{repo}/...`) but
//! little else. A personal account has no members, teams or organization
//! settings, and GitHub shows its private repositories only to the account
//! itself.

use {
    crate::github::{GitHub, http_status},
    anyhow::{Context as _, Result, bail},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Organization,
    User {
        /// Whether the token belongs to this account, which is what it takes
        /// to see the account's private repositories.
        is_token_owner: bool,
    },
}

#[derive(Debug, Clone)]
pub struct Owner {
    /// The name as GitHub spells it. Names are case-insensitive, but this one
    /// is part of every storage key, and `cuthbertlab` and `cuthbertLab` must
    /// not end up as two separate backups.
    pub login: String,
    pub kind: Kind,
}

impl Owner {
    /// Finds out what `name` is, and how GitHub spells it.
    pub async fn look_up(github: &GitHub, name: &str) -> Result<Self> {
        let profile = github
            .get_json(&format!("users/{name}"))
            .await
            .with_context(|| format!("looking up {name} (does it exist, and can the token see it?)"))?;
        let login = profile["login"].as_str().with_context(|| format!("account {name} has no login"))?;
        if !login.eq_ignore_ascii_case(name) {
            bail!("asked for {name}, but GitHub answered with {login}");
        }
        let kind = match profile["type"].as_str() {
            Some("Organization") => Kind::Organization,
            Some("User") => Kind::User {
                is_token_owner: token_owner(github).await?.eq_ignore_ascii_case(login),
            },
            other => bail!("{login} is neither an organization nor a user account (type {other:?})"),
        };
        Ok(Self {
            login: login.to_string(),
            kind,
        })
    }

    pub fn is_user(&self) -> bool {
        matches!(self.kind, Kind::User { .. })
    }

    /// The REST path that lists every repository the owner owns, as far as
    /// the token can see.
    pub fn repos_path(&self) -> String {
        let login = &self.login;
        match self.kind {
            Kind::Organization => format!("orgs/{login}/repos?type=all&sort=full_name"),
            // Only the account itself is shown its private repositories, and
            // only through this endpoint. `affiliation=owner` leaves out
            // repositories it merely collaborates on, or reaches through an
            // organization.
            Kind::User {
                is_token_owner: true,
            } => "user/repos?affiliation=owner&visibility=all&sort=full_name".into(),
            Kind::User {
                is_token_owner: false,
            } => format!("users/{login}/repos?type=owner&sort=full_name"),
        }
    }

    /// Why some repositories may be missing from [`repos_path`](Self::repos_path), if they may.
    pub fn visibility_warning(&self) -> Option<String> {
        (self.kind
            == Kind::User {
                is_token_owner: false,
            })
        .then(|| {
            format!(
                "the token does not belong to {}, so only public repositories are visible; use a token of {} to \
                 include private ones",
                self.login, self.login
            )
        })
    }
}

/// The login of the account the token belongs to, or an empty string for a
/// token that belongs to no user (such as a GitHub App's).
async fn token_owner(github: &GitHub) -> Result<String> {
    match github.get_json("user").await {
        Ok(user) => Ok(user["login"].as_str().unwrap_or_default().to_string()),
        Err(e) if matches!(http_status(&e), Some(403 | 404)) => Ok(String::new()),
        Err(e) => Err(e.context("finding out whom the token belongs to")),
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, Owner};

    #[test]
    fn each_kind_of_owner_lists_its_own_repositories() {
        let owner = |kind| Owner {
            login: "dacut".into(),
            kind,
        };

        let org = owner(Kind::Organization);
        assert_eq!(org.repos_path(), "orgs/dacut/repos?type=all&sort=full_name");
        assert!(!org.is_user() && org.visibility_warning().is_none());

        let me = owner(Kind::User {
            is_token_owner: true,
        });
        assert_eq!(me.repos_path(), "user/repos?affiliation=owner&visibility=all&sort=full_name");
        assert!(me.is_user() && me.visibility_warning().is_none());

        let someone_else = owner(Kind::User {
            is_token_owner: false,
        });
        assert_eq!(someone_else.repos_path(), "users/dacut/repos?type=owner&sort=full_name");
        assert!(someone_else.visibility_warning().unwrap().contains("only public repositories"));
    }
}
