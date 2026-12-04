//! The parts of GitHub that only exist in the GraphQL API: Discussions and
//! Projects (v2).
//!
//! Every connection is paginated to the end. Nested connections (comments in a
//! discussion, replies to a comment, items in a project) are fetched a first
//! page at a time with their parent and then topped up individually, so nothing
//! is silently truncated at a page boundary.
//!
//! # Older servers
//!
//! GitHub Enterprise Server lags github.com, and an older release lacks some
//! of the fields asked for here. GraphQL rejects a whole query over a single
//! unknown field, so fields that not every supported server has are marked:
//!
//! * `{?Type.field text?}` keeps `text` only if `Type` has `field`;
//! * `{?Union|Member text?}` keeps `text` only if `Member` belongs to `Union`.
//!
//! [`Schema`] asks the server (once) about every type a marker names, and
//! [`Schema::render`] resolves the markers. Unmarked fields exist on every
//! GitHub Enterprise Server release from 3.0 on, and Discussions from 3.6.

use {
    crate::{github::GitHub, owner::Owner},
    anyhow::{Context as _, Result},
    regex::Regex,
    serde_json::{Value, json},
    std::{
        collections::{BTreeSet, HashMap, HashSet},
        sync::LazyLock,
    },
};

const DISCUSSION_FIELDS: &str = r#"
fragment Actor on Actor { login url }
fragment Reactions on Reactable { reactionGroups { content {?ReactionGroup.reactors reactors { totalCount }?} } }
fragment CommentFields on DiscussionComment {
  id databaseId url body createdAt updatedAt lastEditedAt publishedAt
  author { ...Actor } editor { ...Actor } authorAssociation
  isAnswer isMinimized minimizedReason deletedAt upvoteCount
  ...Reactions
}
"#;

const DISCUSSIONS: &str = r#"
query($owner: String!, $name: String!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    discussions(first: 25, after: $cursor, orderBy: {field: CREATED_AT, direction: ASC}) {
      pageInfo { hasNextPage endCursor }
      nodes {
        id databaseId number title url body createdAt updatedAt lastEditedAt publishedAt
        author { ...Actor } editor { ...Actor } authorAssociation
        category { id name {?DiscussionCategory.slug slug?} }
        labels(first: 100) { nodes { name } }
        {?Discussion.closed closed?} {?Discussion.closedAt closedAt?} {?Discussion.stateReason stateReason?}
        locked activeLockReason upvoteCount
        {?Discussion.isAnswered isAnswered?} answerChosenAt answerChosenBy { ...Actor } answer { id databaseId }
        {?Discussion.poll poll { question totalVoteCount options(first: 50) { nodes { option totalVoteCount } } }?}
        ...Reactions
        comments(first: 50) {
          pageInfo { hasNextPage endCursor }
          nodes {
            ...CommentFields
            replies(first: 50) {
              pageInfo { hasNextPage endCursor }
              nodes { ...CommentFields replyTo { id databaseId } }
            }
          }
        }
      }
    }
  }
}
"#;

const MORE_COMMENTS: &str = r#"
query($id: ID!, $cursor: String) {
  node(id: $id) {
    ... on Discussion {
      comments(first: 50, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes {
          ...CommentFields
          replies(first: 50) {
            pageInfo { hasNextPage endCursor }
            nodes { ...CommentFields replyTo { id databaseId } }
          }
        }
      }
    }
  }
}
"#;

const MORE_REPLIES: &str = r#"
query($id: ID!, $cursor: String) {
  node(id: $id) {
    ... on DiscussionComment {
      replies(first: 100, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes { ...CommentFields replyTo { id databaseId } }
      }
    }
  }
}
"#;

const DISCUSSION_CATEGORIES: &str = r#"
query($owner: String!, $name: String!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    discussionCategories(first: 100, after: $cursor) {
      pageInfo { hasNextPage endCursor }
      nodes { id name {?DiscussionCategory.slug slug?} description emoji isAnswerable createdAt updatedAt }
    }
  }
}
"#;

const PULL_REQUESTS: &str = r#"
query($owner: String!, $name: String!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequests(first: 50, after: $cursor, orderBy: {field: CREATED_AT, direction: ASC}) {
      pageInfo { hasNextPage endCursor }
      nodes {
        id number url
        additions deletions changedFiles
        mergedAt mergedBy { ...Actor }
        reviewDecision
        closingIssuesReferences(first: 100) { nodes { number repository { nameWithOwner } } }
        ...Reactions
        reviews(first: 50) {
          pageInfo { hasNextPage endCursor }
          nodes { ...ReviewFields }
        }
      }
    }
  }
}
"#;

const MORE_REVIEWS: &str = r#"
query($id: ID!, $cursor: String) {
  node(id: $id) {
    ... on PullRequest {
      reviews(first: 100, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes { ...ReviewFields }
      }
    }
  }
}
"#;

const REVIEW_FIELDS: &str = r#"
fragment Actor on Actor { login url }
fragment Reactions on Reactable { reactionGroups { content {?ReactionGroup.reactors reactors { totalCount }?} } }
fragment ReviewFields on PullRequestReview {
  id databaseId url state body
  createdAt submittedAt updatedAt lastEditedAt
  author { ...Actor } authorAssociation
  commit { oid }
  comments { totalCount }
  ...Reactions
}
"#;

const ISSUE_NUMBERS: &str = r#"
query($owner: String!, $name: String!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    issues(first: 100, after: $cursor, orderBy: {field: CREATED_AT, direction: ASC}) {
      pageInfo { hasNextPage endCursor }
      nodes { number }
    }
  }
}
"#;

const PROJECTS: &str = r#"
query($org: String!, $cursor: String) {
  organization(login: $org) {
    projectsV2(first: 20, after: $cursor, orderBy: {field: NUMBER, direction: ASC}) {
      pageInfo { hasNextPage endCursor }
      nodes {
        id databaseId number title shortDescription readme url public {?ProjectV2.template template?}
        closed closedAt createdAt updatedAt
        creator { login url }
        repositories(first: 100) { nodes { nameWithOwner } }
        fields(first: 100) {
          nodes {
            __typename
            ... on ProjectV2FieldCommon { id databaseId name dataType createdAt updatedAt }
            ... on ProjectV2SingleSelectField {
              options {
                id name
                {?ProjectV2SingleSelectFieldOption.color color?}
                {?ProjectV2SingleSelectFieldOption.description description?}
              }
            }
            ... on ProjectV2IterationField {
              configuration {
                duration startDay
                iterations { id title startDate duration }
                completedIterations { id title startDate duration }
              }
            }
          }
        }
        views(first: 100) {
          nodes { id databaseId number name layout filter createdAt updatedAt }
        }
      }
    }
  }
}
"#;

// Page sizes here are bounded by GitHub's limit of 500,000 "possible nodes"
// per query, which counts every nested connection at its maximum size: this
// asks for at most 25 x (50 x 110 + 20), about 138,000. A project cannot have
// more than 50 fields, so `fieldValues(first: 50)` is always complete.
const PROJECT_ITEMS: &str = r#"
query($id: ID!, $cursor: String) {
  node(id: $id) {
    ... on ProjectV2 {
      items(first: 25, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes {
          id databaseId type isArchived createdAt updatedAt
          creator { login url }
          content {
            __typename
            ... on Issue { number title url state repository { nameWithOwner } }
            # Aliased because the two `state`s have different types, which
            # GraphQL does not allow side by side; renamed back afterwards.
            ... on PullRequest { number title url pullRequestState: state repository { nameWithOwner } }
            ... on DraftIssue {
              id title body createdAt updatedAt
              creator { login url }
              assignees(first: 20) { nodes { login } }
            }
          }
          fieldValues(first: 50) {
            nodes {
              __typename
              ... on ProjectV2ItemFieldTextValue { text field { ...FieldName } }
              ... on ProjectV2ItemFieldNumberValue { number field { ...FieldName } }
              ... on ProjectV2ItemFieldDateValue { date field { ...FieldName } }
              ... on ProjectV2ItemFieldSingleSelectValue { name optionId field { ...FieldName } }
              ... on ProjectV2ItemFieldIterationValue { title iterationId startDate duration field { ...FieldName } }
              ... on ProjectV2ItemFieldLabelValue { labels(first: 50) { nodes { name } } field { ...FieldName } }
              ... on ProjectV2ItemFieldUserValue { users(first: 20) { nodes { login } } field { ...FieldName } }
              ... on ProjectV2ItemFieldMilestoneValue { milestone { number title } field { ...FieldName } }
              ... on ProjectV2ItemFieldRepositoryValue { repository { nameWithOwner } field { ...FieldName } }
              ... on ProjectV2ItemFieldPullRequestValue {
                pullRequests(first: 20) { nodes { number url } }
                field { ...FieldName }
              }
              ... on ProjectV2ItemFieldReviewerValue {
                reviewers(first: 20) {
                  nodes {
                    __typename ... on User { login } ... on Team { slug }
                    {?RequestedReviewer|Bot ... on Bot { login }?}
                  }
                }
                field { ...FieldName }
              }
            }
          }
        }
      }
    }
  }
}
fragment FieldName on ProjectV2FieldConfiguration { ... on ProjectV2FieldCommon { name } }
"#;

/// All of a repository's discussions, each with its complete comment tree.
///
/// In the result, `comments` and `replies` are plain arrays rather than
/// GraphQL connections.
pub async fn discussions(github: &GitHub, owner: &str, name: &str) -> Result<Vec<Value>> {
    let schema = Schema::of(github).await?;
    let first_page = schema.render(&format!("{DISCUSSIONS}{DISCUSSION_FIELDS}"));
    let more_comments = schema.render(&format!("{MORE_COMMENTS}{DISCUSSION_FIELDS}"));
    let more_replies = schema.render(&format!("{MORE_REPLIES}{DISCUSSION_FIELDS}"));

    let mut discussions = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let data = github.graphql(&first_page, json!({ "owner": owner, "name": name, "cursor": cursor })).await?;
        let mut connection = take(data, &["repository", "discussions"])?;
        let page = Page::from(&mut connection)?;

        for mut discussion in page.nodes {
            let discussion_id = id_of(&discussion)?;
            let mut comments = complete(github, &more_comments, &discussion_id, "comments", &mut discussion).await?;
            for comment in &mut comments {
                let comment_id = id_of(comment)?;
                let replies = complete(github, &more_replies, &comment_id, "replies", comment).await?;
                comment["replies"] = Value::Array(replies);
            }
            discussion["comments"] = Value::Array(comments);
            flatten(&mut discussion, "labels");
            discussions.push(discussion);
        }

        match page.next {
            Some(next) => cursor = Value::String(next),
            None => break,
        }
    }
    Ok(discussions)
}

/// One entry per pull request, holding what the REST pull request list does
/// not: every review (approvals, change requests, review summaries), who
/// merged it, the size of the diff, the issues it closes, and reactions.
///
/// REST can only return reviews one pull request at a time, which on a large
/// repository costs more requests than everything else put together. This
/// fetches them fifty pull requests to a page.
///
/// In the result, `reviews` and `closingIssuesReferences` are plain arrays.
pub async fn pull_requests(github: &GitHub, owner: &str, name: &str) -> Result<Vec<Value>> {
    let schema = Schema::of(github).await?;
    let first_page = schema.render(&format!("{PULL_REQUESTS}{REVIEW_FIELDS}"));
    let more_reviews = schema.render(&format!("{MORE_REVIEWS}{REVIEW_FIELDS}"));

    let mut pulls = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let data = github.graphql(&first_page, json!({ "owner": owner, "name": name, "cursor": cursor })).await?;
        let mut connection = take(data, &["repository", "pullRequests"])?;
        let page = Page::from(&mut connection)?;

        for mut pull in page.nodes {
            let pull_id = id_of(&pull)?;
            let reviews = complete(github, &more_reviews, &pull_id, "reviews", &mut pull).await?;
            pull["reviews"] = Value::Array(reviews);
            flatten(&mut pull, "closingIssuesReferences");
            pulls.push(pull);
        }

        match page.next {
            Some(next) => cursor = Value::String(next),
            None => break,
        }
    }
    Ok(pulls)
}

/// The number of every issue (not pull request) in the repository. An
/// independent source to check the REST issue list against.
pub async fn issue_numbers(github: &GitHub, owner: &str, name: &str) -> Result<Vec<u64>> {
    let query = Schema::of(github).await?.render(ISSUE_NUMBERS);
    let mut numbers = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let data = github.graphql(&query, json!({ "owner": owner, "name": name, "cursor": cursor })).await?;
        let mut connection = take(data, &["repository", "issues"])?;
        let page = Page::from(&mut connection)?;
        for node in &page.nodes {
            numbers.push(node["number"].as_u64().context("issue without a number")?);
        }
        match page.next {
            Some(next) => cursor = Value::String(next),
            None => break,
        }
    }
    Ok(numbers)
}

/// The categories discussions are filed under.
pub async fn discussion_categories(github: &GitHub, owner: &str, name: &str) -> Result<Vec<Value>> {
    let query = Schema::of(github).await?.render(DISCUSSION_CATEGORIES);
    let mut categories = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let data = github.graphql(&query, json!({ "owner": owner, "name": name, "cursor": cursor })).await?;
        let mut connection = take(data, &["repository", "discussionCategories"])?;
        let page = Page::from(&mut connection)?;
        categories.extend(page.nodes);
        match page.next {
            Some(next) => cursor = Value::String(next),
            None => break,
        }
    }
    Ok(categories)
}

/// The GraphQL type, and the field of the root query, for an owner.
fn owner_type(owner: &Owner) -> (&'static str, &'static str) {
    if owner.is_user() {
        ("User", "user")
    } else {
        ("Organization", "organization")
    }
}

/// Whether the server has Projects (v2) at all, for this kind of owner.
/// GitHub Enterprise Server gained them in 3.7 (as a preview) and 3.8
/// (generally available).
pub async fn projects_v2_supported(github: &GitHub, owner: &Owner) -> Result<bool> {
    Ok(Schema::of(github).await?.has_field(owner_type(owner).0, "projectsV2"))
}

/// [`PROJECTS`], asking for the projects of `owner`. Organizations and users
/// have the same `projectsV2` connection; only the root field differs.
fn projects_query(owner: &Owner) -> String {
    let field = owner_type(owner).1;
    PROJECTS.replacen("organization(login: $org)", &format!("{field}(login: $org)"), 1)
}

/// Every Project (v2) owned by the organization or user, open or closed, each
/// with all of its fields, views and items (draft issues included).
pub async fn owner_projects(github: &GitHub, owner: &Owner) -> Result<Vec<Value>> {
    let schema = Schema::of(github).await?;
    let (projects_query, items_query) = (schema.render(&projects_query(owner)), schema.render(PROJECT_ITEMS));
    let root = owner_type(owner).1;
    let mut projects = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let data = github.graphql(&projects_query, json!({ "org": owner.login, "cursor": cursor })).await?;
        let mut connection = take(data, &[root, "projectsV2"])?;
        let page = Page::from(&mut connection)?;

        for mut project in page.nodes {
            let project_id = id_of(&project)?;
            // Items are fetched separately from the start: a project can hold
            // thousands, each with many field values.
            project["items"] = json!({ "pageInfo": { "hasNextPage": true, "endCursor": null }, "nodes": [] });
            let mut items = complete(github, &items_query, &project_id, "items", &mut project).await?;
            for item in &mut items {
                flatten(item, "fieldValues");
                if let Some(content) = item.get_mut("content").and_then(Value::as_object_mut)
                    && let Some(state) = content.remove("pullRequestState")
                {
                    content.insert("state".into(), state);
                }
            }
            project["items"] = Value::Array(items);
            for field in ["fields", "views", "repositories"] {
                flatten(&mut project, field);
            }
            projects.push(project);
        }

        match page.next {
            Some(next) => cursor = Value::String(next),
            None => break,
        }
    }
    Ok(projects)
}

/// Every query in this module, for finding the types its markers ask about.
const ALL_QUERIES: &[&str] = &[
    DISCUSSION_FIELDS,
    DISCUSSIONS,
    MORE_COMMENTS,
    MORE_REPLIES,
    DISCUSSION_CATEGORIES,
    PULL_REQUESTS,
    MORE_REVIEWS,
    REVIEW_FIELDS,
    ISSUE_NUMBERS,
    PROJECTS,
    PROJECT_ITEMS,
];

/// Types asked about outside of markers.
const OTHER_PROBED_TYPES: &[&str] = &["Organization", "User"];

/// A version-dependent part of a query; see the module documentation.
static MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)\{\?([A-Za-z_][A-Za-z0-9_]*)([.|])([A-Za-z_][A-Za-z0-9_]*)\s(.*?)\?\}").unwrap());

/// The parts of the server's GraphQL schema that the queries depend on.
#[derive(Debug, Default)]
pub struct Schema {
    /// Type name to its field names (for objects and interfaces) or member
    /// names (for unions). A type the server does not have is absent.
    types: HashMap<String, HashSet<String>>,
}

impl Schema {
    /// The schema of `github`'s server, probed on first use.
    pub async fn of(github: &GitHub) -> Result<&Schema> {
        github.schema.get_or_try_init(|| Self::probe(github)).await
    }

    /// Asks the server, in a single introspection query, about every type
    /// the queries' markers name.
    async fn probe(github: &GitHub) -> Result<Self> {
        let mut names: BTreeSet<&str> = OTHER_PROBED_TYPES.iter().copied().collect();
        for query in ALL_QUERIES {
            names.extend(MARKER.captures_iter(query).map(|marker| marker.get(1).unwrap().as_str()));
        }
        let names: Vec<&str> = names.into_iter().collect();
        // GitHub allows each introspection field only twice per query, so
        // the types are asked about two at a time. Type names are plain
        // identifiers (the marker pattern sees to that), so they can go
        // straight into the query.
        let queries = names.chunks(2).enumerate().map(|(chunk, pair)| {
            let fields: String = pair
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    format!(
                        "t{}: __type(name: \"{name}\") {{ name fields(includeDeprecated: true) {{ name }} possibleTypes {{ name }} }}\n",
                        chunk * 2 + i
                    )
                })
                .collect();
            github.graphql_owned(format!("query {{\n{fields}}}"))
        });
        let mut data = serde_json::Map::new();
        for answer in
            futures::future::try_join_all(queries).await.context("asking the GraphQL API which fields it supports")?
        {
            if let Value::Object(answer) = answer {
                data.extend(answer);
            }
        }
        let schema = Self::from_introspection(&Value::Object(data), names.len());
        let missing = schema.missing();
        if !missing.is_empty() {
            tracing::info!(
                missing = missing.join(", "),
                "this server's GraphQL API lacks some fields; leaving them out"
            );
        }
        Ok(schema)
    }

    fn from_introspection(data: &Value, count: usize) -> Self {
        let mut types = HashMap::new();
        for i in 0..count {
            let found = &data[format!("t{i}")];
            let Some(name) = found["name"].as_str() else {
                continue;
            };
            let names = |key: &str| -> Vec<String> {
                found[key]
                    .as_array()
                    .map(|list| list.iter().filter_map(|item| item["name"].as_str().map(str::to_string)).collect())
                    .unwrap_or_default()
            };
            let members: HashSet<String> = names("fields").into_iter().chain(names("possibleTypes")).collect();
            types.insert(name.to_string(), members);
        }
        Self {
            types,
        }
    }

    pub fn has_field(&self, type_name: &str, field: &str) -> bool {
        self.types.get(type_name).is_some_and(|members| members.contains(field))
    }

    /// Resolves the markers in `query`.
    pub fn render(&self, query: &str) -> String {
        MARKER
            .replace_all(query, |marker: &regex::Captures| {
                // Both kinds of marker are a membership test: a field of a
                // type, or a member of a union.
                if self.has_field(&marker[1], &marker[3]) {
                    marker[4].to_string()
                } else {
                    String::new()
                }
            })
            .into_owned()
    }

    /// The marked fields this server lacks, as `Type.field`.
    fn missing(&self) -> Vec<String> {
        let mut missing: BTreeSet<String> = BTreeSet::new();
        for query in ALL_QUERIES {
            for marker in MARKER.captures_iter(query) {
                if !self.has_field(&marker[1], &marker[3]) {
                    missing.insert(format!("{}{}{}", &marker[1], &marker[2], &marker[3]));
                }
            }
        }
        missing.into_iter().collect()
    }
}

/// One page of a GraphQL connection.
struct Page {
    nodes: Vec<Value>,
    /// Cursor for the next page, if there is one.
    next: Option<String>,
}

impl Page {
    fn from(connection: &mut Value) -> Result<Self> {
        let nodes = match connection.get_mut("nodes").map(Value::take) {
            // Nodes can be null when an individual item is not visible to the token.
            Some(Value::Array(nodes)) => nodes.into_iter().filter(|node| !node.is_null()).collect(),
            _ => anyhow::bail!("GraphQL connection has no nodes: {connection}"),
        };
        let info = &connection["pageInfo"];
        let next = if info["hasNextPage"].as_bool().unwrap_or(false) {
            Some(info["endCursor"].as_str().context("GraphQL connection has more pages but no cursor")?.to_string())
        } else {
            None
        };
        Ok(Self {
            nodes,
            next,
        })
    }
}

/// Takes the first page of `parent[field]` (already fetched along with the
/// parent) and keeps requesting further pages via `query` until the connection
/// is exhausted. Returns all nodes.
async fn complete(
    github: &GitHub,
    query: &str,
    parent_id: &str,
    field: &str,
    parent: &mut Value,
) -> Result<Vec<Value>> {
    let mut connection = parent.get_mut(field).map(Value::take).unwrap_or(Value::Null);
    let mut page = Page::from(&mut connection).with_context(|| format!("reading {field} of {parent_id}"))?;
    let mut nodes = std::mem::take(&mut page.nodes);
    while let Some(cursor) = page.next {
        let data = github.graphql(query, json!({ "id": parent_id, "cursor": cursor })).await?;
        let mut connection = take(data, &["node", field])?;
        page = Page::from(&mut connection)?;
        nodes.append(&mut page.nodes);
    }
    Ok(nodes)
}

/// Replaces the connection at `value[field]` (`{"nodes": [...]}`) with its
/// bare list of nodes. Only for connections fetched in a single page.
fn flatten(value: &mut Value, field: &str) {
    if let Some(connection) = value.get_mut(field)
        && let Some(nodes) = connection.get_mut("nodes").map(Value::take)
    {
        *connection = nodes;
    }
}

fn take(mut data: Value, path: &[&str]) -> Result<Value> {
    let mut current = &mut data;
    for key in path {
        current = current
            .get_mut(*key)
            .filter(|value| !value.is_null())
            .with_context(|| format!("GraphQL response has no {}", path.join(".")))?;
    }
    Ok(current.take())
}

fn id_of(node: &Value) -> Result<String> {
    Ok(node["id"].as_str().context("GraphQL node has no id")?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema(types: &[(&str, &[&str])]) -> Schema {
        Schema {
            types: types
                .iter()
                .map(|(name, members)| (name.to_string(), members.iter().map(|m| m.to_string()).collect()))
                .collect(),
        }
    }

    #[test]
    fn markers_keep_what_the_server_has_and_drop_the_rest() {
        let query = "a {?Discussion.poll poll { question }?} b {?Discussion.closed closed?} c \
                     {?RequestedReviewer|Bot ... on Bot { login }?} d";
        let new = schema(&[("Discussion", &["poll", "closed"]), ("RequestedReviewer", &["User", "Bot"])]);
        assert_eq!(new.render(query), "a poll { question } b closed c ... on Bot { login } d");
        let old = schema(&[("Discussion", &["closed"]), ("RequestedReviewer", &["User"])]);
        assert_eq!(old.render(query), "a  b closed c  d");
        // A type the server does not have at all.
        assert_eq!(Schema::default().render(query), "a  b  c  d");
    }

    #[test]
    fn every_query_renders_to_plain_graphql() {
        // With everything present, and with nothing: no marker syntax may survive.
        let full = Schema {
            types: MARKER
                .captures_iter(&ALL_QUERIES.concat())
                .map(|m| (m[1].to_string(), HashSet::from([m[3].to_string()])))
                .fold(HashMap::new(), |mut types: HashMap<String, HashSet<String>>, (name, members)| {
                    types.entry(name).or_default().extend(members);
                    types
                }),
        };
        for schema in [&full, &Schema::default()] {
            for query in ALL_QUERIES {
                let rendered = schema.render(query);
                assert!(!rendered.contains("{?") && !rendered.contains("?}"), "{rendered}");
                assert_eq!(rendered.matches('{').count(), rendered.matches('}').count(), "{rendered}");
            }
        }
        assert!(full.missing().is_empty());
    }

    #[test]
    fn projects_are_asked_of_the_right_kind_of_owner() {
        use crate::owner::{Kind, Owner};
        let owner = |kind| Owner {
            login: "someone".into(),
            kind,
        };
        let org = projects_query(&owner(Kind::Organization));
        assert_eq!(org, PROJECTS);
        for is_token_owner in [true, false] {
            let user = projects_query(&owner(Kind::User {
                is_token_owner,
            }));
            assert!(user.contains("user(login: $org)") && !user.contains("organization("), "{user}");
            assert_eq!(user.replacen("user(login:", "organization(login:", 1), PROJECTS);
        }
    }

    #[test]
    fn introspection_results_are_read() {
        let data = json!({
            "t0": { "name": "Discussion", "fields": [{"name": "poll"}, {"name": "closed"}], "possibleTypes": null },
            "t1": { "name": "RequestedReviewer", "fields": null, "possibleTypes": [{"name": "User"}] },
            "t2": null,
        });
        let schema = Schema::from_introspection(&data, 3);
        assert!(schema.has_field("Discussion", "poll"));
        assert!(schema.has_field("RequestedReviewer", "User"));
        assert!(!schema.has_field("RequestedReviewer", "Bot"));
        assert!(!schema.has_field("ProjectV2", "template"));
    }

    #[test]
    fn pages_report_whether_more_follow() {
        let mut last = json!({"pageInfo": {"hasNextPage": false, "endCursor": "abc"}, "nodes": [{"id": "1"}, null]});
        let page = Page::from(&mut last).unwrap();
        assert_eq!(page.nodes, vec![json!({"id": "1"})]);
        assert_eq!(page.next, None);

        let mut more = json!({"pageInfo": {"hasNextPage": true, "endCursor": "abc"}, "nodes": []});
        assert_eq!(Page::from(&mut more).unwrap().next.as_deref(), Some("abc"));

        // Claiming more pages without saying where they start is an error,
        // not a reason to stop early.
        let mut broken = json!({"pageInfo": {"hasNextPage": true, "endCursor": null}, "nodes": []});
        assert!(Page::from(&mut broken).is_err());
        assert!(Page::from(&mut json!({"pageInfo": {}})).is_err());
    }

    #[test]
    fn flatten_unwraps_connections() {
        let mut value = json!({"labels": {"nodes": [{"name": "bug"}]}, "title": "t"});
        flatten(&mut value, "labels");
        flatten(&mut value, "missing");
        assert_eq!(value, json!({"labels": [{"name": "bug"}], "title": "t"}));
    }

    #[test]
    fn take_walks_a_path_and_rejects_nulls() {
        let data = json!({"repository": {"discussions": {"nodes": []}}});
        assert_eq!(take(data, &["repository", "discussions"]).unwrap(), json!({"nodes": []}));
        assert!(take(json!({"repository": null}), &["repository", "discussions"]).is_err());
    }
}
