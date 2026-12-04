//! Reading credentials from a `.netrc` file, the way command-line git does.
//!
//! The format has no formal specification, and implementations disagree on
//! the details. This follows curl, which is what git uses to read the file,
//! so that an entry that works for `git clone` works here too:
//!
//! * The file is a stream of words separated by any whitespace. Line breaks
//!   carry no meaning, so an entry may sit on one line or be spread over many.
//! * `machine <host>` starts an entry, and `default` starts one that applies
//!   to any host. `login`, `password` and `account` each take the next word as
//!   their value. Keywords are case-insensitive; unknown words are ignored.
//! * A word starting with `#` begins a comment that runs to the end of the
//!   line. A `#` inside a word, as in `password ab#cd`, is part of the word.
//! * A word starting with `"` runs to the next unescaped `"` on the same
//!   line, and may contain spaces. Inside it, `\n`, `\r` and `\t` are control
//!   characters and a backslash before any other character stands for that
//!   character, so `\"` and `\\` give `"` and `\`.
//! * `macdef` starts a macro definition, which runs to the next blank line
//!   (or a line of only whitespace) and is skipped.
//! * The first `machine` entry for a host wins. `default` is used only when
//!   no `machine` entry matches, wherever it appears in the file.

use {
    anyhow::{Context as _, Result, bail},
    std::path::{Path, PathBuf},
};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Entry {
    pub login: Option<String>,
    pub password: Option<String>,
    pub account: Option<String>,
}

#[derive(Debug, Default)]
pub struct Netrc {
    machines: Vec<(String, Entry)>,
    default: Option<Entry>,
}

/// What a value-taking keyword fills in.
#[derive(Clone, Copy)]
enum Field {
    Login,
    Password,
    Account,
}

/// What the next word means.
enum Expect {
    Keyword,
    Host,
    Value(Field),
}

/// Which entry the keywords currently being read belong to.
enum Target {
    /// Before the first `machine` or `default`: keywords here are ignored.
    Nothing,
    Machine(usize),
    Default,
    /// A second `default` entry: read but ignored, as the first one wins.
    Ignored,
}

impl Netrc {
    pub fn parse(text: &str) -> Result<Self> {
        let mut netrc = Self::default();
        let mut expect = Expect::Keyword;
        let mut target = Target::Nothing;
        let mut in_macdef = false;

        for (index, line) in text.lines().enumerate() {
            if in_macdef {
                in_macdef = !line.trim().is_empty();
                continue;
            }
            for word in words(line).with_context(|| format!("line {}", index + 1))? {
                match expect {
                    Expect::Host => {
                        netrc.machines.push((word, Entry::default()));
                        target = Target::Machine(netrc.machines.len() - 1);
                        expect = Expect::Keyword;
                    }
                    Expect::Value(field) => {
                        let entry = match target {
                            Target::Machine(i) => Some(&mut netrc.machines[i].1),
                            Target::Default => netrc.default.as_mut(),
                            Target::Nothing | Target::Ignored => None,
                        };
                        if let Some(entry) = entry {
                            let slot = match field {
                                Field::Login => &mut entry.login,
                                Field::Password => &mut entry.password,
                                Field::Account => &mut entry.account,
                            };
                            *slot = Some(word);
                        }
                        expect = Expect::Keyword;
                    }
                    Expect::Keyword => match word.to_ascii_lowercase().as_str() {
                        "machine" => expect = Expect::Host,
                        "default" => {
                            target = if netrc.default.is_some() {
                                Target::Ignored
                            } else {
                                netrc.default = Some(Entry::default());
                                Target::Default
                            };
                        }
                        "login" => expect = Expect::Value(Field::Login),
                        "password" => expect = Expect::Value(Field::Password),
                        "account" => expect = Expect::Value(Field::Account),
                        "macdef" => {
                            // The macro's name and body follow; skip to the
                            // blank line that ends it.
                            in_macdef = true;
                            break;
                        }
                        _ => {}
                    },
                }
            }
        }
        Ok(netrc)
    }

    /// The credentials for `host`: its first `machine` entry, or else the
    /// `default` entry. Host names are compared case-insensitively.
    pub fn find(&self, host: &str) -> Option<&Entry> {
        self.machines
            .iter()
            .find(|(machine, _)| machine.eq_ignore_ascii_case(host))
            .map(|(_, entry)| entry)
            .or(self.default.as_ref())
    }

    /// Like [`Netrc::find`], but without falling back to `default`.
    pub fn find_machine(&self, host: &str) -> Option<&Entry> {
        self.machines.iter().find(|(machine, _)| machine.eq_ignore_ascii_case(host)).map(|(_, entry)| entry)
    }
}

/// Splits one line into words, handling quotes and comments.
fn words(line: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut chars = line.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let Some(first) = chars.next() else {
            break;
        };
        match first {
            '#' => break,
            '"' => {
                let mut word = String::new();
                loop {
                    match chars.next() {
                        None => bail!("a quoted word is missing its closing quote"),
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            None => bail!("a quoted word ends in a backslash"),
                            Some('n') => word.push('\n'),
                            Some('r') => word.push('\r'),
                            Some('t') => word.push('\t'),
                            Some(other) => word.push(other),
                        },
                        Some(c) => word.push(c),
                    }
                }
                words.push(word);
            }
            first => {
                let mut word = String::from(first);
                while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
                    word.push(c);
                }
                words.push(word);
            }
        }
    }
    Ok(words)
}

/// Where to look for the file: `$NETRC` if it is set, otherwise `.netrc` in
/// the home directory (on Windows, `_netrc` as well).
///
/// Returns the path and whether it was asked for explicitly.
fn candidates() -> (Vec<PathBuf>, bool) {
    if let Some(path) = std::env::var_os("NETRC").filter(|path| !path.is_empty()) {
        return (vec![PathBuf::from(path)], true);
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).filter(|home| !home.is_empty());
    let Some(home) = home.map(PathBuf::from) else {
        return (Vec::new(), false);
    };
    let mut paths = vec![home.join(".netrc")];
    if cfg!(windows) {
        paths.push(home.join("_netrc"));
    }
    (paths, false)
}

/// Reads the netrc file, if there is one. A file named by `$NETRC` must
/// exist; the one in the home directory need not.
pub fn load() -> Result<Option<(PathBuf, Netrc)>> {
    let (paths, explicit) = candidates();
    for path in paths {
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                warn_if_exposed(&path);
                let netrc = Netrc::parse(&text).with_context(|| format!("cannot parse {}", path.display()))?;
                return Ok(Some((path, netrc)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !explicit => {}
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }
    Ok(None)
}

/// ftp and Python refuse a netrc that other users can read; curl and git
/// accept it. Accept it too, but say so.
fn warn_if_exposed(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Ok(metadata) = std::fs::metadata(path)
            && metadata.permissions().mode() & 0o077 != 0
        {
            tracing::warn!(
                path = %path.display(),
                "the netrc file can be read by other users; consider `chmod 600` on it"
            );
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::{Entry, Netrc, words};

    fn entry(login: Option<&str>, password: Option<&str>) -> Entry {
        Entry {
            login: login.map(Into::into),
            password: password.map(Into::into),
            account: None,
        }
    }

    fn password<'a>(netrc: &'a Netrc, host: &str) -> Option<&'a str> {
        netrc.find(host)?.password.as_deref()
    }

    #[test]
    fn layout_does_not_matter() {
        let one_line = "machine ghe.example.com login me password ghp_one";
        let spread = "machine\n  ghe.example.com\nlogin me\n\n\tpassword\tghp_one\n";
        let crammed = "machine a.example.com login x password pa machine ghe.example.com login me password ghp_one";
        for text in [one_line, spread, crammed] {
            let netrc = Netrc::parse(text).unwrap();
            assert_eq!(netrc.find("ghe.example.com"), Some(&entry(Some("me"), Some("ghp_one"))), "{text:?}");
        }
        let windows = Netrc::parse("machine ghe.example.com\r\n  login me\r\n  password ghp_one\r\n").unwrap();
        assert_eq!(password(&windows, "ghe.example.com"), Some("ghp_one"));
    }

    #[test]
    fn hosts_and_keywords_are_case_insensitive() {
        let netrc = Netrc::parse("MACHINE GHE.Example.COM Login me PASSWORD ghp_x").unwrap();
        assert_eq!(netrc.find("ghe.example.com"), Some(&entry(Some("me"), Some("ghp_x"))));
    }

    #[test]
    fn comments_start_only_at_the_start_of_a_word() {
        let netrc = Netrc::parse(
            "# GitHub Enterprise\n\
             machine ghe.example.com # the old server\n\
             login me #password wrong\n\
             password ab#cd\n\
             #machine other.example.com password nope\n",
        )
        .unwrap();
        assert_eq!(netrc.find("ghe.example.com"), Some(&entry(Some("me"), Some("ab#cd"))));
        assert_eq!(netrc.find("other.example.com"), None);
    }

    #[test]
    fn quoted_words_may_hold_spaces_and_escapes() {
        assert_eq!(
            words(r#"password "a b" "say \"hi\"" "back\\slash" "\t\x""#).unwrap(),
            ["password", "a b", r#"say "hi""#, r"back\slash", "\tx"]
        );
        assert_eq!(words(r##"password "#not-a-comment" x"##).unwrap(), ["password", "#not-a-comment", "x"]);
        assert_eq!(words(r#"password """#).unwrap(), ["password", ""]);
        assert!(words(r#"password "unterminated"#).is_err());
        assert!(words(r#"password "ends in \"#).is_err());

        let error = format!("{:#}", Netrc::parse("machine a\npassword \"oops\n").unwrap_err());
        assert!(error.contains("line 2"), "{error}");
    }

    #[test]
    fn macro_definitions_are_skipped_up_to_a_blank_line() {
        let netrc = Netrc::parse(
            "machine ftp.example.com login anon password x\n\
             macdef init\n\
             machine ghe.example.com password wrong\n\
             \"unbalanced quote\n\
             \x20\t\n\
             machine ghe.example.com login me password right\n",
        )
        .unwrap();
        assert_eq!(password(&netrc, "ghe.example.com"), Some("right"));
        assert_eq!(password(&netrc, "ftp.example.com"), Some("x"));

        // A macro at the end of the file needs no blank line after it.
        let netrc = Netrc::parse("machine a password x\nmacdef m\ncd /pub").unwrap();
        assert_eq!(password(&netrc, "a"), Some("x"));
    }

    #[test]
    fn the_first_machine_entry_wins_and_default_comes_last() {
        let netrc = Netrc::parse(
            "default login anonymous password guest\n\
             machine ghe.example.com password first\n\
             machine ghe.example.com password second\n\
             default password ignored\n",
        )
        .unwrap();
        assert_eq!(password(&netrc, "ghe.example.com"), Some("first"));
        assert_eq!(netrc.find("elsewhere.example.com"), Some(&entry(Some("anonymous"), Some("guest"))));
        assert_eq!(netrc.find_machine("elsewhere.example.com"), None);
    }

    #[test]
    fn stray_and_unknown_words_are_ignored() {
        let netrc = Netrc::parse(
            "login nobody password nothing\n\
             machine ghe.example.com port 443 account ops password ghp_x\n\
             machine truncated.example.com password",
        )
        .unwrap();
        let ghe = netrc.find("ghe.example.com").unwrap();
        assert_eq!((ghe.password.as_deref(), ghe.account.as_deref()), (Some("ghp_x"), Some("ops")));
        assert_eq!(netrc.find("truncated.example.com"), Some(&Entry::default()));
        assert!(Netrc::parse("").unwrap().find("anything").is_none());
    }
}
