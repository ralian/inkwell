//! The magic at the start of a pathspec: `:(top,icase)` and `:/`.

use super::PathspecError;
use crate::attr::{Assignment, AttrState, is_valid_name};
use crate::ctype::{is_glob_special, is_pathspec_magic};

/// The `PATHSPEC_*` flags.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Magic {
    /// `top`, `/`: relative to the top of the work tree.
    pub top: bool,
    /// `literal`: no wildcards.
    pub literal: bool,
    /// `glob`: `*` does not match `/`, but `**` does.
    pub glob: bool,
    /// `icase`: ignore case, except in the prefix.
    pub icase: bool,
    /// `exclude`, `!`, `^`: leave out what matches.
    pub exclude: bool,
    /// `prefix:<n>`: how much of the path is the prefix. Git uses this to
    /// pass pathspecs to other commands.
    pub prefix_len: Option<usize>,
    /// `attr:<states>`: what the attributes of the path must be.
    pub attributes: Option<Vec<Assignment>>,
}

/// `struct pathspec_item`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// The pathspec as it was given.
    pub original: Vec<u8>,
    /// `match`: the path or pattern, relative to the top of the work tree.
    pub path: Vec<u8>,
    /// How much of `path` is the directory it was given in, where nothing is
    /// a wildcard.
    pub prefix_len: usize,
    /// `nowildcard_len`: how much of `path` comes before the first wildcard.
    pub literal_len: usize,
    /// `PATHSPEC_ONESTAR`: the only wildcard is one `*`.
    pub one_star: bool,
    /// Its magic, with what applies to all.
    pub magic: Magic,
}

impl Item {
    /// * `original`: the pathspec as it was given.
    /// * `path`: the path relative to the top of the work tree.
    /// * `prefix_len`: how much of `path` is the prefix.
    /// * `magic`: its magic.
    pub fn new(original: &[u8], path: Vec<u8>, prefix_len: usize, magic: Magic) -> Self {
        let wildcard = path.iter().position(|&byte| is_glob_special(byte));
        let wildcard = wildcard.filter(|_| !magic.literal);
        let literal_len = wildcard.unwrap_or(path.len()).max(prefix_len);
        let one_star = match &path[literal_len..] {
            [b'*', rest @ ..] => !magic.glob && !rest.iter().any(|&byte| is_glob_special(byte)),
            _ => false,
        };
        Self {
            original: original.into(),
            path,
            prefix_len,
            literal_len,
            one_star,
            magic,
        }
    }

    /// Whether some of it is a pattern.
    pub fn has_wildcard(&self) -> bool {
        self.literal_len < self.path.len()
    }
}

/// `parse_element_magic`: the magic of a pathspec, and the rest.
pub fn parse_magic(spec: &[u8]) -> Result<(Magic, &[u8]), PathspecError> {
    match spec {
        [b':', b'(', rest @ ..] => parse_long(spec, rest),
        [b':', rest @ ..] => parse_short(spec, rest),
        _ => Ok((Magic::default(), spec)),
    }
}

fn bad(spec: &[u8], reason: String) -> PathspecError {
    let spec = spec.into();
    PathspecError::Magic { spec, reason }
}

/// `parse_long_magic`: names between parentheses.
fn parse_long<'a>(spec: &[u8], rest: &'a [u8]) -> Result<(Magic, &'a [u8]), PathspecError> {
    let mut magic = Magic::default();
    let mut rest = rest;
    loop {
        let (name, end) = rest.split_at(name_len(rest));
        match name {
            b"" => {}
            b"top" => magic.top = true,
            b"literal" => magic.literal = true,
            b"glob" => magic.glob = true,
            b"icase" => magic.icase = true,
            b"exclude" => magic.exclude = true,
            // Git accepts it, and it does nothing.
            b"attr" => {}
            name if name.starts_with(b"attr:") => {
                if magic.attributes.is_some() {
                    let reason = "Only one 'attr:' specification is allowed.";
                    return Err(bad(spec, reason.into()));
                }
                let states = parse_attributes(&name[b"attr:".len()..]);
                magic.attributes = Some(states.map_err(|reason| bad(spec, reason))?);
            }
            name => {
                let name_text = String::from_utf8_lossy(name);
                let Some(digits) = name.strip_prefix(b"prefix:") else {
                    return Err(bad(spec, format!("Invalid pathspec magic '{name_text}'")));
                };
                let len = str::from_utf8(digits).ok().and_then(|len| len.parse().ok());
                let reason = "invalid parameter for pathspec magic 'prefix'";
                magic.prefix_len = Some(len.ok_or_else(|| bad(spec, reason.into()))?);
            }
        }
        match end {
            [b',', next @ ..] => rest = next,
            [_, path @ ..] => return Ok((magic, path)),
            [] => {
                let reason = "Missing ')' at the end of pathspec magic";
                return Err(bad(spec, reason.into()));
            }
        }
    }
}

/// `parse_pathspec_attr_match`: `text -diff !eol merge=union`. Fails with the
/// reason.
fn parse_attributes(text: &[u8]) -> Result<Vec<Assignment>, String> {
    if text.is_empty() {
        return Err("attr spec must not be empty".into());
    }
    let words = text.split(|&byte| byte == b' ');
    let words = words.filter(|word| !word.is_empty());
    let states = words.map(|word| {
        let equals = word.iter().position(|&byte| byte == b'=');
        let (name, state) = match (word, equals) {
            ([b'!', name @ ..], _) => (name, AttrState::Unspecified),
            ([b'-', name @ ..], _) => (name, AttrState::Unset),
            (_, Some(at)) => {
                let value = unescape_value(&word[at + 1..])?;
                (&word[..at], AttrState::Value(value))
            }
            (_, None) => (word, AttrState::Set),
        };
        if !is_valid_name(name) {
            let name = String::from_utf8_lossy(name);
            return Err(format!("invalid attribute name {name}"));
        }
        Ok((name.into(), state))
    });
    states.collect()
}

/// `attr_value_unescape`.
fn unescape_value(text: &[u8]) -> Result<Vec<u8>, String> {
    let mut value = Vec::with_capacity(text.len());
    let mut bytes = text.iter().copied();
    while let Some(byte) = bytes.next() {
        let byte = if byte == b'\\' {
            let escaped = bytes.next();
            escaped.ok_or("Escape character '\\' not allowed as last character in attr value")?
        } else {
            byte
        };
        if !byte.is_ascii_alphanumeric() && !b",-_".contains(&byte) {
            let byte = byte.escape_ascii();
            return Err(format!("cannot use '{byte}' for value matching"));
        }
        value.push(byte);
    }
    Ok(value)
}

/// `strcspn_escaped`: the bytes before the next `,` or `)` without a `\`.
fn name_len(text: &[u8]) -> usize {
    let mut escaped = false;
    let end = text.iter().position(|&byte| {
        let ends = !escaped && matches!(byte, b',' | b')');
        escaped = !escaped && byte == b'\\';
        ends
    });
    end.unwrap_or(text.len())
}

/// `parse_short_magic`: punctuation, up to a second `:` or anything else.
fn parse_short<'a>(spec: &[u8], rest: &'a [u8]) -> Result<(Magic, &'a [u8]), PathspecError> {
    let mut magic = Magic::default();
    let is_magic = |&byte: &u8| byte == b'^' || byte != b':' && is_pathspec_magic(byte);
    let len = rest.iter().take_while(|byte| is_magic(byte)).count();
    let (signs, path) = rest.split_at(len);
    for &sign in signs {
        match sign {
            b'/' => magic.top = true,
            b'!' | b'^' => magic.exclude = true,
            sign => {
                let reason = format!("Unimplemented pathspec magic '{}'", char::from(sign));
                return Err(bad(spec, reason));
            }
        }
    }
    Ok((magic, path.strip_prefix(b":").unwrap_or(path)))
}
