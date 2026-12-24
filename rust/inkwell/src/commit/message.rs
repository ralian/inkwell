//! Cleaning up commit messages, from `sequencer.c`, `strbuf.c` and
//! `wt-status.c`.

use crate::config::{Config, ConfigError};
use crate::ctype::is_space;

const CUT_LINE: &[u8] = b"------------------------ >8 ------------------------\n";

/// `enum commit_msg_cleanup_mode`: what is removed from a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cleanup {
    /// `verbatim`: nothing.
    Verbatim,
    /// `whitespace`: spaces at the ends of lines, and needless empty lines.
    Whitespace,
    /// `strip`: the same, and comments.
    Strip,
    /// `scissors`: the same as `whitespace`, and everything after the line
    /// from [`cut_line`].
    Scissors,
}

impl Cleanup {
    /// `get_cleanup_mode`. `None` if there is no such mode.
    ///
    /// * `name`: the value of `--cleanup` or `commit.cleanup`.
    /// * `editor`: whether the user edits the message.
    pub fn from_name(name: &[u8], editor: bool) -> Option<Self> {
        Some(match name {
            b"default" if editor => Self::Strip,
            b"scissors" if editor => Self::Scissors,
            b"default" | b"scissors" | b"whitespace" => Self::Whitespace,
            b"verbatim" => Self::Verbatim,
            b"strip" => Self::Strip,
            _ => return None,
        })
    }

    /// `cleanup_message`: the message to store.
    ///
    /// * `text`: the message as it was written.
    /// * `comment`: what comments start with.
    pub fn apply(self, text: &[u8], comment: &[u8]) -> Vec<u8> {
        match self {
            Self::Verbatim => text.to_vec(),
            Self::Whitespace => strip_space(text, None),
            Self::Strip => strip_space(text, Some(comment)),
            Self::Scissors => {
                let cut = [comment, b" ", CUT_LINE].concat();
                let mut starts = 0..text.len();
                let end = starts
                    .find(|&at| text[at..].starts_with(&cut) && (at == 0 || text[at - 1] == b'\n'));
                strip_space(&text[..end.unwrap_or(text.len())], None)
            }
        }
    }

    /// `message_is_empty`: whether a message says nothing. Those with only
    /// `Signed-off-by:` lines do not.
    ///
    /// * `text`: the message, cleaned up.
    pub fn is_empty(self, text: &[u8]) -> bool {
        let mut lines = text.split(|&byte| byte == b'\n');
        let is_blank = |line: &[u8]| line.iter().all(|&byte| is_space(byte));
        (self != Self::Verbatim || text.is_empty())
            && lines.all(|line| line.starts_with(b"Signed-off-by: ") || is_blank(line))
    }
}

/// `strbuf_stripspace`: remove spaces at the ends of lines and empty lines at
/// the start, at the end and after another. The last line gets a line break.
///
/// * `text`: the text.
/// * `comment`: also remove lines that start with this.
pub fn strip_space(text: &[u8], comment: Option<&[u8]>) -> Vec<u8> {
    let is_comment = |line: &&[u8]| comment.is_some_and(|comment| line.starts_with(comment));
    let lines = text.split_inclusive(|&byte| byte == b'\n');
    let mut stripped = Vec::with_capacity(text.len() + 1);
    let mut empty_line = false;
    for line in lines.filter(|line| !is_comment(line)) {
        let Some(last) = line.iter().rposition(|&byte| !is_space(byte)) else {
            empty_line = true;
            continue;
        };
        if std::mem::take(&mut empty_line) && !stripped.is_empty() {
            stripped.push(b'\n');
        }
        stripped.extend(&line[..=last]);
        stripped.push(b'\n');
    }
    stripped
}

/// `strbuf_add_commented_lines`: turn text into comments.
///
/// * `text`: the lines.
/// * `comment`: what comments start with.
pub fn commented(text: &[u8], comment: &[u8]) -> Vec<u8> {
    let lines = text.split_inclusive(|&byte| byte == b'\n');
    let lines = lines.flat_map(|line| {
        let space: &[u8] = if b"\n\t".contains(&line[0]) {
            b""
        } else {
            b" "
        };
        [
            comment,
            space,
            line.strip_suffix(b"\n").unwrap_or(line),
            b"\n",
        ]
    });
    lines.collect::<Vec<_>>().concat()
}

/// `wt_status_append_cut_line`: the line that ends the message with
/// [`Cleanup::Scissors`], and an explanation.
///
/// * `comment`: what comments start with.
pub fn cut_line(comment: &[u8]) -> Vec<u8> {
    let explanation = b"Do not modify or remove the line above.\n\
                        Everything below it will be ignored.\n";
    commented(&[CUT_LINE, explanation].concat(), comment)
}

/// `core.commentChar` and `core.commentString`: what comments start with, `#`
/// by default. `None` is `auto`: something that no line of the message starts
/// with.
///
/// * `config`: the repository's configuration.
pub fn comment_prefix(config: &Config) -> Result<Option<&[u8]>, ConfigError> {
    let keys: [&[u8]; 2] = [b"core.commentchar", b"core.commentstring"];
    let mut entries = config.entries().iter().rev();
    let Some((key, value)) = entries.find(|(key, _)| keys.contains(&&key[..])) else {
        return Ok(Some(b"#"));
    };
    let bad = |reason| ConfigError {
        key: key.clone(),
        reason,
    };
    match value.as_deref() {
        None => Err(bad("the value is missing")),
        Some(b"") => Err(bad("must have at least one character")),
        Some(value) if value.contains(&b'\n') => Err(bad("cannot contain a line break")),
        Some(value) if value.eq_ignore_ascii_case(b"auto") => Ok(None),
        value => Ok(value),
    }
}
