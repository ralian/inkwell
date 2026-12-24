//! The syntax of configuration files and of the variables that `git -c`
//! sets.

use std::ops::Range;

use super::ConfigEntry;
use crate::ctype::is_space;

const BOM: &[u8] = b"\xef\xbb\xbf";

fn is_key_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-'
}

/// `struct config_source`: a position in a file.
struct Source<'a> {
    rest: &'a [u8],
    line: usize,
    eof: bool,
}

/// `git_parse_source`: the settings in a file, or the number of the line
/// with an error.
pub fn parse_file(data: &[u8]) -> Result<Vec<ConfigEntry>, usize> {
    let entries = parse_with_ranges(data)?;
    Ok(entries.into_iter().map(|(entry, _)| entry).collect())
}

/// Like [`parse_file`], but also returns where each setting is: from its key to
/// the end of its last line.
pub fn parse_with_ranges(data: &[u8]) -> Result<Vec<(ConfigEntry, Range<usize>)>, usize> {
    let mut source = Source {
        rest: data.strip_prefix(BOM).unwrap_or(data),
        line: 1,
        eof: false,
    };
    let entries = source.entries(data.len());
    entries.ok_or(source.line)
}

impl Source<'_> {
    /// `get_next_char`: the end of the file reads as a line break.
    fn next(&mut self) -> u8 {
        if let Some(rest) = self.rest.strip_prefix(b"\r\n") {
            self.rest = rest;
            self.line += 1;
            return b'\n';
        }
        let Some((&byte, rest)) = self.rest.split_first() else {
            self.eof = true;
            self.line += 1;
            return b'\n';
        };
        self.rest = rest;
        self.line += usize::from(byte == b'\n');
        byte
    }

    /// * `len`: the length of the file.
    fn entries(&mut self, len: usize) -> Option<Vec<(ConfigEntry, Range<usize>)>> {
        let mut entries = Vec::new();
        let mut section = Vec::new();
        let mut comment = false;
        loop {
            match self.next() {
                b'\n' if self.eof => return Some(entries),
                b'\n' => comment = false,
                _ if comment => {}
                byte if is_space(byte) => {}
                b'#' | b';' => comment = true,
                b'[' => {
                    section = self.section().filter(|name| !name.is_empty())?;
                    section.push(b'.');
                }
                byte if byte.is_ascii_alphabetic() => {
                    let mut key = section.clone();
                    key.push(byte.to_ascii_lowercase());
                    let start = len - self.rest.len() - 1;
                    let entry = self.entry(key)?;
                    entries.push((entry, start..len - self.rest.len()));
                }
                _ => return None,
            }
        }
    }

    /// `get_base_var`: a section's name, up to the `]`.
    fn section(&mut self) -> Option<Vec<u8>> {
        let mut name = Vec::new();
        loop {
            match self.next() {
                b']' => return Some(name),
                _ if self.eof => return None,
                byte if is_space(byte) => return self.subsection(name, byte),
                byte if is_key_char(byte) || byte == b'.' => {
                    name.push(byte.to_ascii_lowercase());
                }
                _ => return None,
            }
        }
    }

    /// `get_extended_base_var`: the `"name"]` after a section and a space.
    fn subsection(&mut self, mut name: Vec<u8>, space: u8) -> Option<Vec<u8>> {
        let mut byte = space;
        while is_space(byte) {
            self.in_line(byte)?;
            byte = self.next();
        }
        if byte != b'"' {
            return None;
        }
        name.push(b'.');
        loop {
            let byte = self.next();
            match self.in_line(byte)? {
                b'"' => break,
                b'\\' => {
                    let byte = self.next();
                    name.push(self.in_line(byte)?);
                }
                byte => name.push(byte),
            }
        }
        (self.next() == b']').then_some(name)
    }

    /// `None` for a line break, where the error is in the line before.
    fn in_line(&mut self, byte: u8) -> Option<u8> {
        if byte == b'\n' {
            self.line -= 1;
            return None;
        }
        Some(byte)
    }

    /// `get_value`: the rest of a key, and its value.
    fn entry(&mut self, mut key: Vec<u8>) -> Option<ConfigEntry> {
        let mut byte = self.next();
        while is_key_char(byte) {
            key.push(byte.to_ascii_lowercase());
            byte = self.next();
        }
        while matches!(byte, b' ' | b'\t') {
            byte = self.next();
        }
        match byte {
            b'\n' => Some((key, None)),
            b'=' => Some((key, Some(self.value()?))),
            _ => None,
        }
    }

    /// `parse_value`: a value, up to the end of the line.
    fn value(&mut self) -> Option<Vec<u8>> {
        let mut value = Vec::new();
        // The length without the unquoted white space at the end.
        let mut len = 0;
        let (mut quoted, mut comment) = (false, false);
        loop {
            match self.next() {
                byte @ b'\n' if quoted => {
                    self.in_line(byte)?;
                }
                b'\n' => break,
                _ if comment => continue,
                byte if is_space(byte) && !quoted => {
                    if !value.is_empty() {
                        value.push(byte);
                    }
                    continue;
                }
                b';' | b'#' if !quoted => {
                    comment = true;
                    continue;
                }
                b'\\' => value.push(match self.next() {
                    b'\n' => {
                        len = value.len();
                        continue;
                    }
                    b't' => b'\t',
                    b'b' => 0x08,
                    b'n' => b'\n',
                    byte @ (b'\\' | b'"') => byte,
                    _ => return None,
                }),
                b'"' => quoted = !quoted,
                byte => value.push(byte),
            }
            len = value.len();
        }
        value.truncate(len);
        // Git's values are C strings.
        let end = value.iter().position(|&byte| byte == 0);
        value.truncate(end.unwrap_or(value.len()));
        Some(value)
    }
}

/// `git_config_parse_key`: a key with the parts that ignore case in lower
/// case, or `None` if it is not valid.
pub fn canonical_key(key: &[u8]) -> Option<Vec<u8>> {
    let first = key.iter().position(|&byte| byte == b'.')?;
    let last = key.iter().rposition(|&byte| byte == b'.')?;
    let (section, subsection, name) = (&key[..first], &key[first..last], &key[last + 1..]);
    let valid = last > 0
        && name.first()?.is_ascii_alphabetic()
        && section.iter().chain(name).all(|&byte| is_key_char(byte))
        && !subsection.contains(&b'\n');
    let (section, name) = (section.to_ascii_lowercase(), name.to_ascii_lowercase());
    valid.then(|| [&section, subsection, b".", &name].concat())
}

/// `parse_config_env_list`: the settings in `GIT_CONFIG_PARAMETERS`, which
/// are `'key'='value'`, or `'key=value'` as older versions wrote them.
pub fn parse_parameters(text: &[u8]) -> Option<Vec<ConfigEntry>> {
    let mut rest = text;
    let mut entries = Vec::new();
    while !rest.is_empty() {
        let (first, after) = dequote(rest)?;
        rest = after;
        let ends = |rest: &[u8]| rest.first().is_none_or(|&byte| is_space(byte));
        let (key, value) = if ends(rest) {
            let mut parts = first.splitn(2, |&byte| byte == b'=');
            let key = parts.next().unwrap_or_default().to_vec();
            (key, parts.next().map(<[u8]>::to_vec))
        } else {
            rest = rest.strip_prefix(b"=")?;
            let mut value = None;
            if !ends(rest) {
                let (text, after) = dequote(rest)?;
                (value, rest) = (Some(text), after);
            }
            (first, value)
        };
        if !ends(rest) {
            return None;
        }
        entries.push((canonical_key(&key)?, value));
        let spaces = rest.iter().take_while(|&&byte| is_space(byte)).count();
        rest = &rest[spaces..];
    }
    Some(entries)
}

/// `sq_dequote_step`: a string in single quotes, and what follows it.
/// Between two quoted parts there may be `\'` or `\!`.
fn dequote(text: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let mut rest = text.strip_prefix(b"'")?;
    let mut value = Vec::new();
    loop {
        let end = rest.iter().position(|&byte| byte == b'\'')?;
        value.extend(&rest[..end]);
        rest = &rest[end + 1..];
        let [b'\\', byte @ (b'\'' | b'!'), b'\'', after @ ..] = rest else {
            return Some((value, rest));
        };
        value.push(*byte);
        rest = after;
    }
}

#[cfg(test)]
mod tests {
    use super::{canonical_key, parse_parameters};

    #[test]
    fn keys_are_checked() {
        let key = |key: &str| canonical_key(key.as_bytes());
        assert_eq!(key("Core.FileMode"), Some(b"core.filemode".into()));
        assert_eq!(key("A.B c.D.E-1"), Some(b"a.B c.D.e-1".into()));
        for bad in ["", "a", ".a", "a.", "a.1", "a_.b", "a.b_", "a.x\ny.b"] {
            assert_eq!(key(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn parameters_are_split() {
        let parsed = parse_parameters(br"'a.b=1=2' 'a.X=y.c'='it'\''s'  'a.d'= 'a.e'").unwrap();
        let expected: [(&[u8], Option<&[u8]>); 4] = [
            (b"a.b", Some(b"1=2")),
            (b"a.X=y.c", Some(b"it's")),
            (b"a.d", None),
            (b"a.e", None),
        ];
        let parsed: Vec<_> = parsed.iter().map(|(k, v)| (&k[..], v.as_deref())).collect();
        assert_eq!(parsed, expected);
        for bad in ["a.b", "'a.b", "'a.b'x", "'a.b'=x", "'a.b'='c'd", "''"] {
            assert_eq!(parse_parameters(bad.as_bytes()), None, "{bad}");
        }
    }
}
