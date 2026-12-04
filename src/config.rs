//! Runtime configuration, read from environment variables.

use std::{path::PathBuf, time::Duration};

use {
    anyhow::{Context as _, Result, bail},
    aws_config::SdkConfig,
    serde_json::Value,
};

#[derive(Debug, Clone)]
pub struct Config {
    /// `GITHUB_ORG`: the organization to back up.
    pub org: String,
    /// `BACKUP_BUCKET`: destination S3 bucket.
    pub bucket: String,
    /// `BACKUP_PREFIX`: key prefix inside the bucket; empty or ending in `/`.
    pub prefix: String,
    /// `BACKUP_LOCAL_DIR` or `--local-dir`: write to a directory instead of S3.
    pub local_dir: Option<PathBuf>,
    /// `S3_FORCE_PATH_STYLE`: address the bucket as `host/bucket` rather than
    /// `bucket.host`, for S3-compatible stores. The endpoint itself comes from
    /// the standard `AWS_ENDPOINT_URL_S3`.
    pub s3_force_path_style: bool,
    /// `GITHUB_TOKEN_PARAMETER`: SSM SecureString parameter holding the token.
    pub token_parameter: Option<String>,
    /// `GITHUB_TOKEN`: the token itself. Takes precedence; meant for local runs.
    token: Option<String>,
    /// `GITHUB_URL` or `--github-url`: web and git endpoint, such as
    /// `https://github.example.com` for GitHub Enterprise Server. Defaults to
    /// `https://github.com`.
    pub web_url: String,
    /// `GITHUB_API_URL`: REST endpoint (GraphQL is derived from it). Normally
    /// left unset and derived from `GITHUB_URL`; see [`endpoints`].
    pub api_url: String,
    /// The `GITHUB_API_URL` that was given, if any, kept so that the API URL
    /// can be derived again when `--github-url` replaces the web URL.
    explicit_api_url: Option<String>,
    /// `GITHUB_CA_BUNDLE` or `--ca-bundle`: a PEM file of extra certificate
    /// authorities to trust, for a server whose certificate comes from a
    /// private CA. The system's trust store is used as well.
    pub ca_bundle: Option<PathBuf>,
    /// `BACKUP_PROJECTS`: whether to back up organization Projects (v2), which
    /// needs the `read:project` scope. Defaults to true so that a token without
    /// the scope fails loudly instead of silently skipping projects.
    pub backup_projects: bool,
    /// `BACKUP_ATTACHMENTS`: whether to download images and files attached to
    /// issues, pull requests, comments, discussions and release notes.
    pub backup_attachments: bool,
    /// `GITHUB_CONCURRENCY`: simultaneous requests to GitHub.
    pub concurrency: usize,
    /// `GITHUB_MAX_RATE_LIMIT_WAIT_SECONDS`: longest the function will sleep for
    /// a rate limit to reset before giving up (the retry then happens at the
    /// Step Functions level).
    pub max_rate_limit_wait: Duration,
    /// `WORK_DIR`: scratch space for clones and downloads.
    pub work_dir: PathBuf,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let config = Self::read(false)?;
        config.validate()?;
        Ok(config)
    }

    /// Like [`Config::from_env`], but validation is deferred until command-line
    /// flags have been applied.
    pub fn from_env_for_cli() -> Result<Self> {
        Self::read(true)
    }

    fn read(lenient: bool) -> Result<Self> {
        let required = |name: &str| -> Result<String> {
            match var(name) {
                Some(value) => Ok(value),
                None if lenient => Ok(String::new()),
                None => bail!("environment variable {name} is required"),
            }
        };
        let explicit_api_url = var("GITHUB_API_URL");
        let (web_url, api_url) = endpoints(var("GITHUB_URL").as_deref(), explicit_api_url.as_deref())?;
        Ok(Self {
            org: required("GITHUB_ORG")?,
            bucket: required("BACKUP_BUCKET")?,
            prefix: normalize_prefix(&var("BACKUP_PREFIX").unwrap_or_default()),
            local_dir: var("BACKUP_LOCAL_DIR").map(PathBuf::from),
            s3_force_path_style: flag("S3_FORCE_PATH_STYLE", false)?,
            token_parameter: var("GITHUB_TOKEN_PARAMETER"),
            token: var("GITHUB_TOKEN"),
            web_url,
            api_url,
            explicit_api_url,
            ca_bundle: var("GITHUB_CA_BUNDLE").map(PathBuf::from),
            backup_projects: flag("BACKUP_PROJECTS", true)?,
            backup_attachments: flag("BACKUP_ATTACHMENTS", true)?,
            concurrency: number("GITHUB_CONCURRENCY", 8)?.clamp(1, 32) as usize,
            max_rate_limit_wait: Duration::from_secs(number("GITHUB_MAX_RATE_LIMIT_WAIT_SECONDS", 300)?),
            work_dir: var("WORK_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir),
        })
    }

    /// Points the backup at another GitHub instance, deriving the API URL
    /// from `url` unless `GITHUB_API_URL` was given explicitly.
    pub fn set_github_url(&mut self, url: &str) -> Result<()> {
        (self.web_url, self.api_url) = endpoints(Some(url), self.explicit_api_url.as_deref())?;
        Ok(())
    }

    /// The server's name as it appears in storage keys: its host name, plus
    /// `_<port>` when it is on a non-standard port.
    pub fn server_name(&self) -> Result<String> {
        let url = parse_url("GITHUB_URL", &self.web_url)?;
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        let name = match url.port() {
            Some(port) => format!("{host}_{port}"),
            None => host,
        };
        Ok(crate::util::key_segment(&name))
    }

    /// Where in storage this organization's backup lives, relative to the
    /// prefix: `<server>/<org>/`. Keeping both in every key means that
    /// backing up another organization, or another server, to the same
    /// bucket and prefix cannot overwrite anything.
    pub fn namespace(&self) -> Result<String> {
        self.validate_org()?;
        Ok(format!("{}/{}/", self.server_name()?, self.org))
    }

    fn validate_org(&self) -> Result<()> {
        if self.org.is_empty() {
            bail!("no organization given: set GITHUB_ORG or pass --org");
        }
        if !self.org.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            bail!("invalid organization name {:?}", self.org);
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        self.validate_org()?;
        if self.local_dir.is_none() && self.bucket.is_empty() {
            bail!("no destination given: set BACKUP_BUCKET, or pass --bucket or --local-dir");
        }
        Ok(())
    }

    /// Returns the GitHub token, from the first of these that is set:
    ///
    /// 1. `GITHUB_TOKEN`;
    /// 2. the SSM parameter named by `GITHUB_TOKEN_PARAMETER`, which may hold
    ///    either the bare token or a JSON object with a `token` key;
    /// 3. the password of the server's entry in the netrc file (`$NETRC`, or
    ///    else `~/.netrc`), as command-line git would use it.
    pub async fn resolve_token(&self, aws: &SdkConfig) -> Result<Token> {
        if let Some(token) = &self.token {
            return Ok(Token {
                value: token.clone(),
                source: TokenSource::Environment,
            });
        }
        if let Some(name) = &self.token_parameter {
            let value = read_token_parameter(aws, name).await?;
            return Ok(Token {
                value,
                source: TokenSource::Ssm(name.clone()),
            });
        }
        if let Some((file, netrc)) = crate::netrc::load()? {
            return self.token_from_netrc(file, &netrc);
        }
        bail!(
            "no GitHub token: set GITHUB_TOKEN_PARAMETER or GITHUB_TOKEN, or add an entry for {} to ~/.netrc",
            self.netrc_hosts()?.join(" or ")
        );
    }

    /// The host names to look up in the netrc file: the server's, and the
    /// API's when that is elsewhere (`api.github.com` for github.com).
    fn netrc_hosts(&self) -> Result<Vec<String>> {
        let mut hosts = Vec::new();
        for (name, url) in [("GITHUB_URL", &self.web_url), ("GITHUB_API_URL", &self.api_url)] {
            let host = parse_url(name, url)?.host_str().unwrap_or_default().to_ascii_lowercase();
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        Ok(hosts)
    }

    /// Takes the token from the first `machine` entry for one of the
    /// [`netrc_hosts`](Self::netrc_hosts), or else from the `default` entry.
    fn token_from_netrc(&self, file: PathBuf, netrc: &crate::netrc::Netrc) -> Result<Token> {
        let hosts = self.netrc_hosts()?;
        let found = hosts
            .iter()
            .find_map(|host| netrc.find_machine(host).map(|entry| (format!("machine {host}"), entry)))
            .or_else(|| netrc.find(&hosts[0]).map(|entry| ("default".to_string(), entry)));
        let Some((entry_name, entry)) = found else {
            bail!(
                "no GitHub token: {} has no entry for {} (and GITHUB_TOKEN and GITHUB_TOKEN_PARAMETER are not set)",
                file.display(),
                hosts.join(" or ")
            );
        };
        let where_ = format!("the `{entry_name}` entry in {}", file.display());
        let value = match entry.password.as_deref().map(str::trim) {
            None | Some("") => bail!("{where_} has no password; it should hold a GitHub personal access token"),
            Some(value) if value.contains(char::is_whitespace) => {
                bail!("the password in {where_} contains whitespace, so it is not a GitHub token")
            }
            Some(value) => value.to_string(),
        };
        Ok(Token {
            value,
            source: TokenSource::Netrc {
                file,
                entry: entry_name,
            },
        })
    }
}

/// A GitHub token, and where it came from.
pub struct Token {
    pub value: String,
    pub source: TokenSource,
}

/// Shows where the token came from, never the token itself.
impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Token(from {})", self.source)
    }
}

pub enum TokenSource {
    Environment,
    Ssm(String),
    Netrc {
        file: PathBuf,
        entry: String,
    },
}

impl std::fmt::Display for TokenSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Environment => write!(f, "GITHUB_TOKEN"),
            Self::Ssm(name) => write!(f, "SSM parameter {name}"),
            Self::Netrc {
                file,
                entry,
            } => write!(f, "the `{entry}` entry in {}", file.display()),
        }
    }
}

/// Reads the token from an SSM parameter.
async fn read_token_parameter(aws: &SdkConfig, name: &str) -> Result<String> {
    let response = aws_sdk_ssm::Client::new(aws)
        .get_parameter()
        .name(name)
        .with_decryption(true)
        .send()
        .await
        .map_err(crate::util::aws_error)
        .with_context(|| format!("cannot read the GitHub token from SSM parameter {name}"))?;
    let raw = response
        .parameter()
        .and_then(|parameter| parameter.value())
        .with_context(|| format!("SSM parameter {name} has no value"))?
        .trim();
    parse_token(raw).with_context(|| format!("SSM parameter {name}"))
}

fn parse_token(raw: &str) -> Result<String> {
    let token = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => map
            .get("token")
            .and_then(Value::as_str)
            .context("holds a JSON object without a \"token\" key")?
            .trim()
            .to_string(),
        _ => raw.to_string(),
    };
    if token.is_empty() || token.contains(char::is_whitespace) {
        bail!("does not contain a usable token");
    }
    Ok(token)
}

const GITHUB_DOT_COM: &str = "https://github.com";
const GITHUB_DOT_COM_API: &str = "https://api.github.com";

/// Works out the web URL and the REST API URL from whichever of the two was
/// given, following the URL scheme of each kind of GitHub:
///
/// | | web | REST API |
/// |---|---|---|
/// | github.com | `https://github.com` | `https://api.github.com` |
/// | GHE.com (data residency) | `https://acme.ghe.com` | `https://api.acme.ghe.com` |
/// | GitHub Enterprise Server | `https://github.example.com` | `https://github.example.com/api/v3` |
///
/// Both are returned without a trailing `/`.
fn endpoints(web: Option<&str>, api: Option<&str>) -> Result<(String, String)> {
    let web = web.map(|url| parse_url("GITHUB_URL", url)).transpose()?;
    let api = api.map(|url| parse_url("GITHUB_API_URL", url)).transpose()?;
    if let Some(web) = &web
        && web.path() != "/"
    {
        bail!("GITHUB_URL must be the server's root URL, such as https://github.example.com, not {web}");
    }
    let origin = |url: &reqwest::Url| url.origin().ascii_serialization();
    let host = |url: &reqwest::Url| url.host_str().unwrap_or_default().to_ascii_lowercase();

    Ok(match (web, api) {
        (None, None) => (GITHUB_DOT_COM.into(), GITHUB_DOT_COM_API.into()),
        (Some(web), Some(api)) => (origin(&web), api.as_str().trim_end_matches('/').into()),
        (Some(web), None) => {
            let api = match host(&web).as_str() {
                "github.com" => GITHUB_DOT_COM_API.into(),
                host if host.ends_with(".ghe.com") => format!("{}://api.{host}", web.scheme()),
                _ => format!("{}/api/v3", origin(&web)),
            };
            (origin(&web), api)
        }
        (None, Some(api)) => {
            let api_url = api.as_str().trim_end_matches('/').to_string();
            let web = match (host(&api).as_str(), api.path().trim_end_matches('/')) {
                ("api.github.com", _) => GITHUB_DOT_COM.into(),
                (host, _) if host.starts_with("api.") && host.ends_with(".ghe.com") => {
                    format!("{}://{}", api.scheme(), &host["api.".len()..])
                }
                (_, "/api/v3") => origin(&api),
                _ => bail!("cannot tell the web URL from GITHUB_API_URL={api_url}; set GITHUB_URL as well"),
            };
            (web, api_url)
        }
    })
}

fn parse_url(name: &str, url: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(url.trim()).with_context(|| format!("{name} is not a valid URL: {url:?}"))?;
    if !matches!(parsed.scheme(), "https" | "http") || parsed.host_str().is_none() {
        bail!("{name} must be an https:// URL, not {url:?}");
    }
    if parsed.query().is_some() || parsed.fragment().is_some() || !parsed.username().is_empty() {
        bail!("{name} must not contain credentials, a query string or a fragment: {url:?}");
    }
    Ok(parsed)
}

/// Makes a key prefix either empty or `/`-terminated, with no leading `/`.
pub fn normalize_prefix(prefix: &str) -> String {
    let trimmed = prefix.trim().trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}/")
    }
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn flag(name: &str, default: bool) -> Result<bool> {
    match var(name).map(|v| v.to_ascii_lowercase()).as_deref() {
        None => Ok(default),
        Some("1" | "true" | "yes" | "on") => Ok(true),
        Some("0" | "false" | "no" | "off") => Ok(false),
        Some(other) => bail!("{name} must be true or false, not {other:?}"),
    }
}

fn number(name: &str, default: u64) -> Result<u64> {
    match var(name) {
        None => Ok(default),
        Some(value) => value.parse().with_context(|| format!("{name} must be a non-negative integer, not {value:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, endpoints, normalize_prefix, parse_token};

    #[tokio::test]
    #[ignore = "needs a local AWS emulator; run `make test-emulator`"]
    async fn emulator_token_is_read_from_ssm() {
        let aws = crate::emulator::aws().await;
        let ssm = aws_sdk_ssm::Client::new(&aws);
        let name = format!("/{}/github-token", crate::emulator::unique("config-test"));
        let mut config = Config::read(true).unwrap();
        config.token = None;
        config.token_parameter = Some(name.clone());

        let error = format!("{:#}", config.resolve_token(&aws).await.unwrap_err());
        assert!(error.contains(&name) && error.contains("ParameterNotFound"), "{error}");

        for (stored, expected) in [("ghp_bare", "ghp_bare"), (r#"{"token": "ghp_json"}"#, "ghp_json")] {
            ssm.put_parameter()
                .name(&name)
                .r#type(aws_sdk_ssm::types::ParameterType::SecureString)
                .overwrite(true)
                .value(stored)
                .send()
                .await
                .unwrap();
            assert_eq!(config.resolve_token(&aws).await.unwrap().value, expected);
        }
    }

    #[test]
    fn tokens_are_parsed() {
        assert_eq!(parse_token("ghp_abc").unwrap(), "ghp_abc");
        assert_eq!(parse_token(r#"{"token": " ghp_abc "}"#).unwrap(), "ghp_abc");
        for bad in ["", "two words", r#"{"key": "ghp_abc"}"#, r#"{"token": ""}"#] {
            assert!(parse_token(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn tokens_are_found_in_netrc() {
        use {crate::netrc::Netrc, std::path::PathBuf};

        let netrc = Netrc::parse(
            "default login anonymous password ghp_default\n\
             machine api.github.com login me password ghp_api\n\
             machine GHE.example.com login me password \"ghp_ghes\"\n\
             machine nopass.example.com login me\n\
             machine spaces.example.com password \"not a token\"\n",
        )
        .unwrap();
        let mut config = Config::read(true).unwrap();
        let lookup = |config: &Config| config.token_from_netrc(PathBuf::from("/home/me/.netrc"), &netrc);

        config.set_github_url("https://ghe.example.com").unwrap();
        assert_eq!(config.netrc_hosts().unwrap(), ["ghe.example.com"]);
        let token = lookup(&config).unwrap();
        assert_eq!(token.value, "ghp_ghes");
        assert_eq!(token.source.to_string(), "the `machine ghe.example.com` entry in /home/me/.netrc");
        assert_eq!(format!("{token:?}"), "Token(from the `machine ghe.example.com` entry in /home/me/.netrc)");

        // github.com's API is on another host; a `machine` entry for either
        // one beats the `default` entry, wherever that appears.
        config.set_github_url("https://github.com").unwrap();
        assert_eq!(config.netrc_hosts().unwrap(), ["github.com", "api.github.com"]);
        assert_eq!(lookup(&config).unwrap().value, "ghp_api");

        config.set_github_url("https://elsewhere.example.com").unwrap();
        let token = lookup(&config).unwrap();
        assert_eq!(
            (token.value.as_str(), token.source.to_string()),
            ("ghp_default", "the `default` entry in /home/me/.netrc".to_string())
        );

        for (url, expected) in [
            ("https://nopass.example.com", "`machine nopass.example.com` entry in /home/me/.netrc has no password"),
            ("https://spaces.example.com", "contains whitespace"),
        ] {
            config.set_github_url(url).unwrap();
            let error = format!("{:#}", lookup(&config).unwrap_err());
            assert!(error.contains(expected), "{error}");
            assert!(!error.contains("not a token\""), "the password must not appear in errors: {error}");
        }

        let without_default = Netrc::parse("machine other.example.com password x").unwrap();
        config.set_github_url("https://ghe.example.com").unwrap();
        let error =
            format!("{:#}", config.token_from_netrc(PathBuf::from("/home/me/.netrc"), &without_default).unwrap_err());
        assert!(error.contains("/home/me/.netrc has no entry for ghe.example.com"), "{error}");
    }

    #[test]
    fn endpoints_are_derived_from_whichever_url_is_given() {
        let derive = |web: Option<&str>, api: Option<&str>| endpoints(web, api).unwrap();
        let pair = |web: &str, api: &str| (web.to_string(), api.to_string());

        let dot_com = pair("https://github.com", "https://api.github.com");
        assert_eq!(derive(None, None), dot_com);
        assert_eq!(derive(Some("https://github.com/"), None), dot_com);
        assert_eq!(derive(None, Some("https://api.github.com")), dot_com);

        let ghes = pair("https://github.example.com", "https://github.example.com/api/v3");
        assert_eq!(derive(Some("https://github.example.com"), None), ghes);
        assert_eq!(derive(Some("https://GitHub.Example.com/"), None), ghes);
        assert_eq!(derive(None, Some("https://github.example.com/api/v3/")), ghes);
        assert_eq!(
            derive(Some("https://github.example.com:8443"), None),
            pair("https://github.example.com:8443", "https://github.example.com:8443/api/v3")
        );

        let ghe_com = pair("https://acme.ghe.com", "https://api.acme.ghe.com");
        assert_eq!(derive(Some("https://acme.ghe.com"), None), ghe_com);
        assert_eq!(derive(None, Some("https://api.acme.ghe.com")), ghe_com);

        // Both given: taken as they are.
        assert_eq!(
            derive(Some("https://git.example.com"), Some("https://api.example.com/github")),
            pair("https://git.example.com", "https://api.example.com/github")
        );
    }

    #[test]
    fn namespaces_name_the_server_and_the_organization() {
        let mut config = Config::read(true).unwrap();
        config.org = "cuthbertLab".into();
        for (url, expected) in [
            ("https://github.com", "github.com/cuthbertLab/"),
            ("https://GitHub.Example.com", "github.example.com/cuthbertLab/"),
            ("https://github.example.com:443", "github.example.com/cuthbertLab/"),
            ("https://github.example.com:8443", "github.example.com_8443/cuthbertLab/"),
            ("http://10.1.2.3:8080", "10.1.2.3_8080/cuthbertLab/"),
            ("https://acme.ghe.com", "acme.ghe.com/cuthbertLab/"),
        ] {
            config.set_github_url(url).unwrap();
            assert_eq!(config.namespace().unwrap(), expected, "{url}");
        }
        config.org = "../x".into();
        assert!(config.namespace().is_err());
    }

    #[test]
    fn unusable_endpoints_are_rejected() {
        for (web, api) in [
            (Some("github.example.com"), None),
            (Some("ftp://github.example.com"), None),
            (Some("https://github.example.com/api/v3"), None),
            (Some("https://user:pass@github.example.com"), None),
            (Some("https://github.example.com/?x=1"), None),
            (None, Some("https://api.example.com/somewhere")),
        ] {
            assert!(endpoints(web, api).is_err(), "{web:?} {api:?}");
        }
    }

    #[test]
    fn prefixes_are_normalized() {
        assert_eq!(normalize_prefix(""), "");
        assert_eq!(normalize_prefix("/"), "");
        assert_eq!(normalize_prefix("github"), "github/");
        assert_eq!(normalize_prefix("/github/"), "github/");
        assert_eq!(normalize_prefix(" a/b "), "a/b/");
    }
}
