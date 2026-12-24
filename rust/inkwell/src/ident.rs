//! Who makes a commit and when, from `ident.c`.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::Path;

use crate::config::{Config, ConfigError, hostname};
use crate::ctype::is_space;
use crate::date::{local_offset, parse_date};
use crate::tempfile::fs;

/// Which of the two people of a commit is meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    /// Who wrote the change.
    Author,
    /// Who makes the commit.
    Committer,
}

/// What the environment says about one person.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IdentVars {
    /// `GIT_AUTHOR_NAME` or `GIT_COMMITTER_NAME`.
    pub name: Option<Vec<u8>>,
    /// `GIT_AUTHOR_EMAIL` or `GIT_COMMITTER_EMAIL`.
    pub email: Option<Vec<u8>>,
    /// `GIT_AUTHOR_DATE` or `GIT_COMMITTER_DATE`.
    pub date: Option<Vec<u8>>,
}

impl IdentVars {
    /// `split_ident_line`: the parts of a line from a commit, to use the same
    /// person and time again. `None` if there is no address. The date is
    /// missing if it is damaged.
    ///
    /// * `line`: `Name <email> 1700000000 +0100`.
    pub fn from_line(line: &[u8]) -> Option<Self> {
        let start = line.iter().position(|&byte| byte == b'<')?;
        let len = line[start..].iter().position(|&byte| byte == b'>')?;
        let name = &line[..start];
        let name_end = name.iter().rposition(|&byte| !is_space(byte));
        let end = line.iter().rposition(|&byte| byte == b'>')?;
        Some(Self {
            name: Some(name[..name_end.map_or(0, |end| end + 1)].to_vec()),
            email: Some(line[start + 1..start + len].to_vec()),
            date: split_date(&line[end + 1..]),
        })
    }
}

/// The end of `split_ident_line`: `1700000000 +0100` as `@1700000000 +0100`.
fn split_date(text: &[u8]) -> Option<Vec<u8>> {
    let split = |text: &[u8], matches: fn(u8) -> bool| {
        text.iter().take_while(|&&byte| matches(byte)).count()
    };
    let is_digit = |byte: u8| byte.is_ascii_digit();
    let text = &text[split(text, is_space)..];
    let (time, rest) = text.split_at(split(text, is_digit));
    let zone = &rest[split(rest, is_space)..];
    let digits = split(zone.get(1..)?, is_digit);
    let is_date = !time.is_empty() && b"+-".contains(&zone[0]) && digits > 0;
    is_date.then(|| [b"@", time, b" ", &zone[..=digits]].concat())
}

/// The account that the process runs as.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Account {
    /// The login name.
    pub login: Vec<u8>,
    /// The GECOS field, which starts with the full name.
    pub gecos: Vec<u8>,
}

/// Where names and addresses come from if they are not configured.
///
/// The default is nothing at all, so that only the configuration counts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IdentEnv {
    /// The variables for the author.
    pub author: IdentVars,
    /// The variables for the committer.
    pub committer: IdentVars,
    /// `EMAIL`.
    pub email: Option<Vec<u8>>,
    /// The user's account.
    pub account: Option<Account>,
    /// What follows the `@` in an address made from the account.
    pub mail_host: Option<Vec<u8>>,
}

#[maybe_async::maybe_async]
impl IdentEnv {
    /// What git would use with these environment variables, on this computer.
    ///
    /// The mail host is that of `/etc/mailname`, or the computer's name if it
    /// has a domain. Git also asks DNS for the domain.
    ///
    /// * `var`: the value of a variable, usually `|name| std::env::var_os(name)`.
    pub async fn from_vars(var: impl Fn(&str) -> Option<OsString>) -> Self {
        let bytes = |name: &str| var(name).map(|value| value.as_encoded_bytes().to_vec());
        let vars = |role: &str| IdentVars {
            name: bytes(&format!("GIT_{role}_NAME")),
            email: bytes(&format!("GIT_{role}_EMAIL")),
            date: bytes(&format!("GIT_{role}_DATE")),
        };
        let (author, committer, email) = (vars("AUTHOR"), vars("COMMITTER"), bytes("EMAIL"));
        let mailname = fs::read(Path::new("/etc/mailname")).await.ok();
        let mailname = mailname.filter(|text| !text.is_empty()).map(|text| {
            let line = text.split(|&byte| byte == b'\n').next();
            let line = line.unwrap_or_default();
            line.strip_suffix(b"\r").unwrap_or(line).to_vec()
        });
        Self {
            author,
            committer,
            email: email.filter(|email| !email.is_empty()),
            account: account(),
            mail_host: mailname.or_else(|| hostname().filter(|name| name.contains(&b'.'))),
        }
    }
}

/// `getpwuid` for the user of the process.
#[cfg(unix)]
fn account() -> Option<Account> {
    use std::ffi::CStr;

    let mut buffer = vec![0; 1 << 14];
    // SAFETY: `passwd` is plain data, for which zeros are valid. All pointers
    // are valid for the call, `buffer` has the given length, and it outlives
    // `entry`, whose strings are in it.
    unsafe {
        let mut entry: libc::passwd = std::mem::zeroed();
        let mut found = std::ptr::null_mut();
        libc::getpwuid_r(
            libc::getuid(),
            &raw mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &raw mut found,
        );
        if found.is_null() || entry.pw_name.is_null() {
            return None;
        }
        let text = |field: *const libc::c_char| {
            (!field.is_null()).then(|| CStr::from_ptr(field).to_bytes().to_vec())
        };
        Some(Account {
            login: text(entry.pw_name)?,
            gecos: text(entry.pw_gecos).unwrap_or_default(),
        })
    }
}

#[cfg(not(unix))]
fn account() -> Option<Account> {
    None
}

impl Account {
    /// `copy_gecos`: the full name, where `&` stands for the login name.
    fn full_name(&self) -> Vec<u8> {
        let mut login = self.login.clone();
        if let Some(first) = login.first_mut() {
            first.make_ascii_uppercase();
        }
        let name = self.gecos.split(|&byte| byte == b',').next();
        let parts: Vec<_> = name
            .unwrap_or_default()
            .split(|&byte| byte == b'&')
            .collect();
        trim(&parts.join(&login[..])).to_vec()
    }
}

/// Why there is no usable name, address or date.
#[derive(Debug, PartialEq, Eq)]
pub enum IdentError {
    /// Nothing says what the name is.
    UnknownName(Role),
    /// Nothing says what the address is.
    UnknownEmail(Role),
    /// The name is empty.
    EmptyName {
        /// The address.
        email: Vec<u8>,
    },
    /// The name has only characters that are left out.
    BadName(Vec<u8>),
    /// The date is not understood.
    BadDate(Vec<u8>),
    /// A setting has a bad value.
    Setting(ConfigError),
}

impl fmt::Display for IdentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = String::from_utf8_lossy;
        let (role, what) = match self {
            Self::UnknownName(role) => (role, "name"),
            Self::UnknownEmail(role) => (role, "email address"),
            Self::EmptyName { email } => {
                return write!(f, "empty ident name (for <{}>) not allowed", text(email));
            }
            Self::BadName(name) => {
                let name = text(name);
                return write!(f, "name consists only of disallowed characters: {name}");
            }
            Self::BadDate(date) => return write!(f, "invalid date format: {}", text(date)),
            Self::Setting(error) => return error.fmt(f),
        };
        write!(
            f,
            "{role:?} identity unknown: there is no {what}\n\n\
             Run\n\n  \
             git config --global user.email \"you@example.com\"\n  \
             git config --global user.name \"Your Name\"\n\n\
             to set your account's default identity."
        )
    }
}

impl std::error::Error for IdentError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Setting(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ConfigError> for IdentError {
    fn from(error: ConfigError) -> Self {
        Self::Setting(error)
    }
}

impl From<IdentError> for io::Error {
    fn from(error: IdentError) -> Self {
        Self::new(io::ErrorKind::InvalidInput, error)
    }
}

/// A person and a time, as they are stored in a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ident {
    /// The name.
    pub name: Vec<u8>,
    /// The address, without `<` and `>`. It may be empty.
    pub email: Vec<u8>,
    /// Seconds since the epoch.
    pub time: u64,
    /// The time zone, in minutes east of UTC.
    pub offset: i32,
    /// `committer_ident_sufficiently_given`: whether the user gave the
    /// address, so that it is not a guess.
    pub explicit: bool,
}

impl Ident {
    /// `fmt_ident` with `IDENT_STRICT`: who has this role now.
    ///
    /// * `role`: the author or the committer.
    /// * `config`: the repository's configuration.
    /// * `env`: what the environment says.
    /// * `now`: the time to use if `env` has no date, in seconds since the
    ///   epoch. Use the same for the author and the committer.
    pub fn new(role: Role, config: &Config, env: &IdentEnv, now: u64) -> Result<Self, IdentError> {
        let (vars, section) = match role {
            Role::Author => (&env.author, "author"),
            Role::Committer => (&env.committer, "committer"),
        };
        let only_config = config.bool("user.useconfigonly")?.unwrap_or(false);
        // With the setting of only one role, the other gets an empty default.
        let default = |field: &str| -> Result<Option<Vec<u8>>, ConfigError> {
            let others = ["author", "committer"].map(|role| format!("{role}.{field}"));
            let given = others.iter().any(|key| config.value(key).is_some());
            let value = config.string(&format!("user.{field}"))?;
            Ok(value.or(given.then_some(&[])).map(<[u8]>::to_vec))
        };
        let own = |field: &str| -> Result<Option<Vec<u8>>, ConfigError> {
            let value = config.string(&format!("{section}.{field}"))?;
            Ok(value.filter(|value| !value.is_empty()).map(<[u8]>::to_vec))
        };

        let unknown = IdentError::UnknownEmail(role);
        let given = vars.email.clone().or(own("email")?);
        let mut explicit = given.is_some() || config.value("user.email").is_some();
        let email = match given.or(default("email")?) {
            Some(email) => email,
            None if only_config => return Err(unknown),
            None => {
                explicit = env.email.is_some();
                let guess = || {
                    let (account, host) = (env.account.as_ref()?, env.mail_host.as_ref()?);
                    Some([&account.login, &b"@"[..], host].concat())
                };
                let email = env.email.clone().or_else(guess).ok_or(unknown)?;
                trim(&email).to_vec()
            }
        };

        let unknown = IdentError::UnknownName(role);
        let name = match vars.name.clone().or(own("name")?).or(default("name")?) {
            Some(name) => name,
            None if only_config => return Err(unknown),
            None => env.account.as_ref().ok_or(unknown)?.full_name(),
        };
        if name.is_empty() {
            return Err(IdentError::EmptyName { email });
        }
        if name.iter().all(|&byte| is_crud(byte)) {
            return Err(IdentError::BadName(name));
        }

        let date = vars.date.as_ref().filter(|date| !date.is_empty());
        let (time, offset) = match date {
            Some(date) => {
                let parsed = parse_date(date, Some(now));
                parsed.ok_or_else(|| IdentError::BadDate(date.clone()))?
            }
            None => (now, local_offset(now)),
        };
        Ok(Self {
            name: without_crud(&name),
            email: without_crud(&email),
            time,
            offset,
            explicit,
        })
    }

    /// `Name <email>`.
    pub fn person(&self) -> Vec<u8> {
        [&self.name, &b" <"[..], &self.email, b">"].concat()
    }

    /// `Name <email> 1700000000 +0100`, as in commits and reflogs.
    pub fn line(&self) -> Vec<u8> {
        let sign = if self.offset < 0 { '-' } else { '+' };
        let offset = self.offset.unsigned_abs();
        let (hours, minutes) = (offset / 60, offset % 60);
        let date = format!(" {} {sign}{hours:02}{minutes:02}", self.time);
        [self.person(), date.into_bytes()].concat()
    }
}

/// `strbuf_trim`.
fn trim(text: &[u8]) -> &[u8] {
    trim_by(text, is_space)
}

fn trim_by(text: &[u8], drop: impl Fn(u8) -> bool) -> &[u8] {
    let start = text.iter().position(|&byte| !drop(byte));
    let end = text.iter().rposition(|&byte| !drop(byte));
    start
        .zip(end)
        .map_or(&[], |(start, end)| &text[start..=end])
}

/// `crud`: what names and addresses may not start or end with.
fn is_crud(byte: u8) -> bool {
    byte <= b' ' || b",:;<>\"\\'".contains(&byte)
}

/// `strbuf_addstr_without_crud`.
fn without_crud(text: &[u8]) -> Vec<u8> {
    let inner = trim_by(text, is_crud).iter().copied();
    inner.filter(|byte| !b"\n<>".contains(byte)).collect()
}

#[cfg(test)]
mod tests {
    use super::{Account, Ident, IdentEnv, IdentError, Role};
    use crate::config::Config;

    fn env() -> IdentEnv {
        IdentEnv {
            account: Some(Account {
                login: b"mc".into(),
                gecos: b" & Donald , room 1".into(),
            }),
            mail_host: Some(b"example.com".into()),
            ..IdentEnv::default()
        }
    }

    #[test]
    fn accounts_are_a_last_resort() {
        let config = Config::default();
        let ident = Ident::new(Role::Author, &config, &env(), 5).unwrap();
        assert_eq!(ident.person(), b"Mc Donald <mc@example.com>");
        assert!(!ident.explicit);
        let env = IdentEnv {
            email: Some(b" me@home ".into()),
            ..env()
        };
        let ident = Ident::new(Role::Author, &config, &env, 5).unwrap();
        assert_eq!(ident.person(), b"Mc Donald <me@home>");
        assert!(ident.explicit);
    }

    #[test]
    fn nothing_is_made_up() {
        let new = |config: &Config, env: &IdentEnv| Ident::new(Role::Committer, config, env, 5);
        let nobody = new(&Config::default(), &IdentEnv::default());
        assert_eq!(nobody, Err(IdentError::UnknownEmail(Role::Committer)));
        let strict = Config::new(vec![(b"user.useconfigonly".into(), None)]);
        let strict = new(&strict, &env());
        assert_eq!(strict, Err(IdentError::UnknownEmail(Role::Committer)));
    }
}
