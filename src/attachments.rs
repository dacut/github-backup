//! Backs up images and files that people attached to issues, pull requests,
//! comments, discussions and release notes.
//!
//! GitHub does not expose attachments through its API. They are ordinary
//! uploads that the text merely links to, so the only way to find them is to
//! look for the links. Each one is stored at
//! `repos/<repo>/attachments/<host>/<path>`, and
//! `metadata/attachments.json.gz` maps every link to where it went.
//!
//! Uploads never change once made, so a link that has been stored is never
//! fetched again.

use std::collections::BTreeSet;

use {
    anyhow::{Context as _, Result},
    futures::StreamExt as _,
    regex::Regex,
    serde_json::{Value, json},
};

use crate::{
    Context,
    storage::Metadata,
    util::{key_segment, truncate},
};

/// Simultaneous downloads. Each one is buffered on local disk.
const CONCURRENCY: usize = 8;

/// Builds the pattern for links to user uploads on the server at `web_url`
/// (`scheme://host[:port]`), across the URL schemes GitHub has used over the
/// years. Anything that can end a URL in Markdown, HTML or prose stops the
/// match.
fn upload_pattern(web_url: &str) -> Result<Regex> {
    let (scheme, authority) =
        web_url.split_once("://").with_context(|| format!("{web_url} is not a scheme://host URL"))?;
    let (scheme, authority) = (regex::escape(scheme), regex::escape(authority));
    let pattern = format!(
        r#"(?x)
        (?:
            {scheme}://{authority}/
            (?:
                # 2023 onwards (GitHub Enterprise Server: 3.13 onwards)
                user-attachments/(?:assets|files)/
              | # files, and 2023-era images, uploaded to a specific repository
                [A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+/(?:files|assets)/[0-9]+/
              | # GitHub Enterprise Server without subdomain isolation
                storage/user/[0-9]+/files/
            )
          | # GitHub Enterprise Server with subdomain isolation
            {scheme}://media\.{authority}/(?:storage/)?user/[0-9]+/files/
          | # github.com, 2016 to 2023; also pasted into other servers' text
            https://user-images\.githubusercontent\.com/
          | # github.com before 2016
            https://cloud\.githubusercontent\.com/assets/
          | https://f\.cloud\.github\.com/assets/
        )
        [^\s"'<>()\[\]{{}}\\|^`]+
        "#
    );
    Ok(Regex::new(&pattern)?)
}

/// The set of attachment links found in a repository's text.
pub struct Links {
    pattern: Regex,
    found: BTreeSet<String>,
}

impl Links {
    /// An empty set, for links to uploads on the server at `web_url`.
    pub fn for_server(web_url: &str) -> Result<Self> {
        Ok(Self {
            pattern: upload_pattern(web_url)?,
            found: BTreeSet::new(),
        })
    }

    /// Collects links from every string anywhere inside `values`.
    pub fn scan(&mut self, values: &[Value]) {
        for value in values {
            self.scan_value(value);
        }
    }

    fn scan_value(&mut self, value: &Value) {
        match value {
            Value::String(text) => self.scan_text(text),
            Value::Array(list) => list.iter().for_each(|value| self.scan_value(value)),
            Value::Object(map) => map.values().for_each(|value| self.scan_value(value)),
            _ => {}
        }
    }

    fn scan_text(&mut self, text: &str) {
        for found in self.pattern.find_iter(text) {
            // Punctuation that ends a sentence rather than a URL.
            let url = found.as_str().trim_end_matches(['.', ',', ';', ':', '!', '?', '*', '_']);
            self.found.insert(url.to_string());
        }
    }
}

pub struct Outcome {
    /// One entry per link: `{"url", "key", "stored"}` plus `"error"` on failure.
    pub index: Vec<Value>,
    pub downloaded: usize,
    pub failed: usize,
    pub first_failure: Option<String>,
}

/// Downloads every link not already in storage.
///
/// A link that cannot be fetched is recorded, not fatal: uploads get deleted,
/// and a dead link in a ten-year-old comment must not fail the backup forever.
pub async fn backup(ctx: &Context, repo: &str, links: Links) -> Result<Outcome> {
    let dir = format!("repos/{repo}/attachments/");
    let stored = ctx.storage.list(&dir).await?;

    let results: Vec<(String, String, Result<bool>)> = futures::stream::iter(links.found)
        .map(|url| {
            let (dir, stored) = (&dir, &stored);
            async move {
                let key = format!("{dir}{}", key_for(&url));
                if stored.contains_key(&key) {
                    return (url, key, Ok(false));
                }
                let result = download(ctx, &url, &key).await.map(|()| true);
                (url, key, result)
            }
        })
        .buffer_unordered(CONCURRENCY)
        .collect()
        .await;

    let mut outcome = Outcome {
        index: Vec::new(),
        downloaded: 0,
        failed: 0,
        first_failure: None,
    };
    let mut results = results;
    results.sort_by(|a, b| a.0.cmp(&b.0));
    for (url, key, result) in results {
        match result {
            Ok(downloaded) => {
                outcome.downloaded += usize::from(downloaded);
                outcome.index.push(json!({ "url": url, "key": key, "stored": true }));
            }
            Err(e) => {
                let error = truncate(&format!("{e:#}"), 300);
                tracing::warn!(url, error, "attachment could not be downloaded");
                outcome.failed += 1;
                outcome.first_failure.get_or_insert_with(|| error.clone());
                outcome.index.push(json!({ "url": url, "key": key, "stored": false, "error": error }));
            }
        }
    }
    Ok(outcome)
}

async fn download(ctx: &Context, url: &str, key: &str) -> Result<()> {
    let scratch = tempfile::Builder::new().prefix("attachment-").tempfile_in(&ctx.config.work_dir)?;
    // Attachments on private repositories need authentication, but only ever
    // send the token to the GitHub server itself (whose media subdomain is
    // the same server), never to a CDN host.
    let authenticated = is_on_server(url, ctx.github.web_url());
    let downloaded = ctx.github.download(url, None, authenticated, scratch.path()).await?;
    let content_type = downloaded.content_type.as_deref().unwrap_or("application/octet-stream");
    let metadata = Metadata::from([("source-url".to_string(), ascii_only(url))]);
    ctx.storage.put_file(key, scratch.path(), content_type, metadata).await?;
    Ok(())
}

/// Whether `url` points at the server at `web_url` or at its media subdomain.
fn is_on_server(url: &str, web_url: &str) -> bool {
    let media = web_url.replacen("://", "://media.", 1);
    [web_url, media.as_str()].iter().any(|base| url.strip_prefix(base).is_some_and(|rest| rest.starts_with('/')))
}

/// Maps a link to a storage key (relative to the attachments directory) that
/// mirrors the URL: `<host>/<path...>`. Query strings are dropped; none of the
/// upload URL schemes use them to select content.
fn key_for(url: &str) -> String {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(url);
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    rest.split('/').filter(|segment| !segment.is_empty()).map(key_segment).collect::<Vec<_>>().join("/")
}

/// S3 user metadata must be ASCII.
fn ascii_only(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_graphic() {
                c
            } else {
                '?'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links_on(server: &str, text: &str) -> Vec<String> {
        let mut links = Links::for_server(server).unwrap();
        links.scan(&[json!({ "body": text, "nested": [{ "body": text }] })]);
        links.found.into_iter().collect()
    }

    fn links_in(text: &str) -> Vec<String> {
        links_on("https://github.com", text)
    }

    #[test]
    fn finds_every_generation_of_upload_link() {
        let cases = [
            "https://github.com/user-attachments/assets/0f1e2d3c-4b5a-6978-8695-a4b3c2d1e0f9",
            "https://github.com/user-attachments/files/15912345/output.musicxml.zip",
            "https://github.com/cuthbertLab/music21/files/7654321/test.mxl.zip",
            "https://github.com/cuthbertLab/music21/assets/1234567/0f1e2d3c-4b5a-6978-8695-a4b3c2d1e0f9",
            "https://user-images.githubusercontent.com/1234567/98765432-0f1e2d00-4b5a-11eb-8695-a4b3c2d1e0f9.png",
            "https://cloud.githubusercontent.com/assets/1234567/7654321/0f1e2d3c-4b5a-11e5-8695-a4b3c2d1e0f9.png",
            "https://f.cloud.github.com/assets/1234567/765432/0f1e2d3c-4b5a-11e3-8695-a4b3c2d1e0f9.png",
        ];
        for url in cases {
            assert_eq!(links_in(&format!("before {url} after")), vec![url.to_string()], "{url}");
        }
    }

    #[test]
    fn finds_enterprise_server_uploads() {
        let server = "https://github.example.com";
        let cases = [
            "https://github.example.com/user-attachments/assets/0f1e2d3c-4b5a-6978-8695-a4b3c2d1e0f9",
            "https://github.example.com/user-attachments/files/42/report.pdf",
            "https://github.example.com/acme/widgets/files/1234/log.txt",
            "https://github.example.com/acme/widgets/assets/7/0f1e2d3c-4b5a-6978-8695-a4b3c2d1e0f9",
            "https://github.example.com/storage/user/27/files/0f1e2d3c-4b5a-11eb-8695-a4b3c2d1e0f9",
            "https://media.github.example.com/user/27/files/0f1e2d3c-4b5a-11eb-8695-a4b3c2d1e0f9",
            "https://media.github.example.com/storage/user/27/files/0f1e2d3c-4b5a-11eb-8695-a4b3c2d1e0f9",
            // Pasted from github.com: public, and worth keeping.
            "https://user-images.githubusercontent.com/1234567/98765432-0f1e2d00.png",
        ];
        for url in cases {
            assert_eq!(links_on(server, &format!("see ![x]({url})")), vec![url.to_string()], "{url}");
        }
        // A server reached over plain http, on an unusual port.
        let url = "http://git.internal:8080/storage/user/3/files/abc";
        assert_eq!(links_on("http://git.internal:8080", url), vec![url.to_string()]);

        for other in [
            "https://github.com/user-attachments/assets/0f1e2d3c",
            "https://github.example.org/user-attachments/assets/0f1e2d3c",
            "https://evil.example.com/github.example.com/storage/user/1/files/x",
            "https://github.example.com/acme/widgets/blob/main/files/1/x.png",
            "https://github.example.com/user/27/files/abc",
        ] {
            assert!(links_on(server, other).is_empty(), "{other}");
        }
    }

    #[test]
    fn the_token_goes_only_to_the_server() {
        let server = "https://github.example.com";
        assert!(is_on_server("https://github.example.com/storage/user/1/files/x", server));
        assert!(is_on_server("https://media.github.example.com/user/1/files/x", server));
        assert!(!is_on_server("https://github.example.com.evil.net/user/1/files/x", server));
        assert!(!is_on_server("https://media.github.example.com.evil.net/x", server));
        assert!(!is_on_server("https://user-images.githubusercontent.com/1/2.png", server));
        assert!(is_on_server("https://github.com/user-attachments/assets/x", "https://github.com"));
    }

    #[test]
    fn links_end_where_markdown_html_and_prose_say_they_do() {
        let url = "https://user-images.githubusercontent.com/1/2-3.png";
        for text in [
            format!("![screenshot]({url})"),
            format!("![screenshot]({url} \"title\")"),
            format!("<img width=\"400\" src=\"{url}\">"),
            format!("<img src='{url}'/>"),
            format!("See {url}."),
            format!("See {url}, which shows it"),
            format!("[![x]({url})]({url})"),
            format!("line one\r\n{url}\r\nline three"),
            format!("**{url}**"),
        ] {
            assert_eq!(links_in(&text), vec![url.to_string()], "{text}");
        }
    }

    #[test]
    fn ordinary_links_are_left_alone() {
        for text in [
            "https://github.com/cuthbertLab/music21/issues/1234",
            "https://github.com/cuthbertLab/music21/blob/master/assets/1/logo.png",
            "https://raw.githubusercontent.com/cuthbertLab/music21/master/README.md",
            "https://avatars.githubusercontent.com/u/1234567?v=4",
            "https://example.com/user-attachments/assets/0f1e2d3c",
            "http://user-images.githubusercontent.com/1/2.png",
        ] {
            assert!(links_in(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn duplicate_links_are_collected_once() {
        let url = "https://github.com/user-attachments/assets/0f1e2d3c-4b5a-6978-8695-a4b3c2d1e0f9";
        assert_eq!(links_in(&format!("{url} and again {url}")).len(), 1);
        assert_eq!(
            key_for("http://git.internal:8080/storage/user/3/files/abc"),
            "git.internal%3A8080/storage/user/3/files/abc"
        );
    }

    #[test]
    fn keys_mirror_the_url_and_cannot_escape() {
        assert_eq!(
            key_for("https://user-images.githubusercontent.com/1234567/98765432-abc.png"),
            "user-images.githubusercontent.com/1234567/98765432-abc.png"
        );
        assert_eq!(
            key_for("https://github.com/cuthbertLab/music21/files/7654321/my%20score.mxl.zip?x=1#frag"),
            "github.com/cuthbertLab/music21/files/7654321/my%2520score.mxl.zip"
        );
        let hostile = key_for("https://github.com/user-attachments/files/1/../../../../etc/passwd");
        assert!(!hostile.split('/').any(|segment| segment == ".."), "{hostile}");
    }
}
