//! The patterns of `.gitignore` and `.gitattributes` files.

use crate::ctype::is_glob_special;
use crate::wildmatch::{CASEFOLD, PATHNAME, wildmatch};

/// `struct path_pattern`: the pattern of one line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pattern {
    /// The pattern, without `!`, and without `/` at the start and the end.
    text: Vec<u8>,
    /// `PATTERN_FLAG_NEGATIVE`: do not ignore what matches.
    pub negative: bool,
    /// `PATTERN_FLAG_MUSTBEDIR`: only directories match.
    only_dirs: bool,
    /// `PATTERN_FLAG_NODIR`: only the last component is compared.
    only_name: bool,
    /// There are no wildcards.
    literal: bool,
}

impl Pattern {
    /// `parse_path_pattern`.
    pub fn parse(line: &[u8]) -> Self {
        let (negative, text) = match line {
            [b'!', text @ ..] => (true, text),
            text => (false, text),
        };
        let dir = text.strip_suffix(b"/");
        let text = dir.unwrap_or(text);
        Self {
            text: text.strip_prefix(b"/").unwrap_or(text).into(),
            negative,
            only_dirs: dir.is_some(),
            only_name: !text.contains(&b'/'),
            literal: !text.iter().any(|&byte| is_glob_special(byte)),
        }
    }

    /// `match_basename` and `match_pathname`.
    ///
    /// * `path`: the path from the directory of the file with the pattern.
    /// * `is_dir`: whether it is a directory.
    /// * `ignore_case`: `core.ignoreCase`.
    pub fn matches(&self, path: &[u8], is_dir: bool, ignore_case: bool) -> bool {
        if self.only_dirs && !is_dir {
            return false;
        }
        let (name, flags) = if self.only_name {
            (path.rsplit(|&byte| byte == b'/').next(), 0)
        } else {
            (Some(path), PATHNAME)
        };
        let name = name.unwrap_or_default();
        if self.literal {
            return self.text == name || ignore_case && self.text.eq_ignore_ascii_case(name);
        }
        let case = if ignore_case { CASEFOLD } else { 0 };
        wildmatch(&self.text, name, flags | case).is_some()
    }
}

/// `struct pattern_list`: the patterns of one ignore file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Patterns(Vec<Pattern>);

impl Patterns {
    /// `add_patterns_from_buffer`.
    ///
    /// * `data`: the contents of the file.
    pub fn parse(data: &[u8]) -> Self {
        let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
        let lines = data.split(|&byte| byte == b'\n');
        let lines = lines.filter(|line| !line.is_empty() && !line.starts_with(b"#"));
        let lines = lines.map(|line| {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let end = line.iter().position(|&byte| byte == 0);
            trim_trailing_spaces(&line[..end.unwrap_or(line.len())])
        });
        Self(lines.map(Pattern::parse).collect())
    }

    /// `last_matching_pattern_from_list`: whether a path is ignored, or
    /// `None` if no pattern says anything about it.
    ///
    /// * `path`: the path from the directory of the ignore file.
    /// * `is_dir`: whether it is a directory.
    pub fn decide(&self, path: &[u8], is_dir: bool) -> Option<bool> {
        let mut patterns = self.0.iter().rev();
        let last = patterns.find(|pattern| pattern.matches(path, is_dir, false))?;
        Some(!last.negative)
    }
}

/// `trim_trailing_spaces`: a space after a `\` stays.
fn trim_trailing_spaces(line: &[u8]) -> &[u8] {
    let mut end = 0;
    let mut escaped = false;
    for (i, &byte) in line.iter().enumerate() {
        if escaped || byte != b' ' {
            end = i + 1;
        }
        escaped = !escaped && byte == b'\\';
    }
    &line[..end]
}

#[cfg(test)]
mod tests {
    use super::Patterns;

    #[test]
    fn the_last_pattern_decides() {
        let patterns = Patterns::parse(b"\xef\xbb\xbf*.o\r\n# x\n!/keep.o\nend\\ \nout/  \n");
        for (path, is_dir, expected) in [
            ("a.o", false, Some(true)),
            ("b/a.o", false, Some(true)),
            ("keep.o", false, Some(false)),
            ("b/keep.o", false, Some(true)),
            ("end ", false, Some(true)),
            ("end", false, None),
            ("out", true, Some(true)),
            ("out", false, None),
            ("# x", false, None),
        ] {
            assert_eq!(patterns.decide(path.as_bytes(), is_dir), expected, "{path}");
        }
    }
}
