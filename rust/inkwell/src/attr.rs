//! What `.gitattributes` files say about a path, from `attr.c`.
//!
//! [`Repository::attributes`] looks a path up. `plan/convert.md` lists what
//! differs from git.

use std::collections::HashMap;
use std::io;
use std::path::Path;

use crate::convert::unsupported;
use crate::dir::ignore::Pattern;
use crate::odb::ObjectStore;
use crate::parse::unquote_c_style;
use crate::read_cache::{IndexRepository, IndexState, worktree_path};
use crate::refs::RefStore;
use crate::repository::Repository;
use crate::tempfile::fs;

/// The largest file that git reads (`ATTR_MAX_FILE_SIZE`).
const MAX_FILE: usize = 100 << 20;
/// Lines from this length on are ignored (`ATTR_MAX_LINE_LENGTH`).
const MAX_LINE: usize = 2048;
const MACRO_PREFIX: &[u8] = b"[attr]";
/// What separates the words of a line.
const BLANK: &[u8] = b" \t\r\n";
/// `builtin_attr`.
const BUILTIN: &[u8] = b"[attr]binary -diff -merge -text";

/// The state of an attribute.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum AttrState {
    /// `ATTR_UNSET`: nothing is said about it, or it is reset with `!text`.
    #[default]
    Unspecified,
    /// `ATTR_TRUE`: `text`.
    Set,
    /// `ATTR_FALSE`: `-text`.
    Unset,
    /// `text=auto`.
    Value(Vec<u8>),
}

/// The attributes of a path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Attributes(HashMap<Vec<u8>, AttrState>);

impl Attributes {
    /// The state of an attribute.
    ///
    /// * `name`: its name, such as `text`.
    pub fn get(&self, name: &str) -> &AttrState {
        const UNSPECIFIED: &AttrState = &AttrState::Unspecified;
        self.0.get(name.as_bytes()).unwrap_or(UNSPECIFIED)
    }

    /// `git_all_attrs`: the attributes that are specified, in no particular
    /// order.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &AttrState)> {
        let all = self.0.iter().map(|(name, state)| (&name[..], state));
        all.filter(|(_, state)| **state != AttrState::Unspecified)
    }
}

/// `struct attr_state`: an attribute and its new state.
type Assignment = (Vec<u8>, AttrState);

/// What a line applies to.
enum Target {
    Paths(Pattern),
    /// `[attr]name`: whatever has this attribute.
    Macro(Vec<u8>),
}

/// `struct match_attr`: one line.
struct Line {
    target: Target,
    states: Vec<Assignment>,
}

/// `struct attr_stack`: the lines of one file.
struct Frame {
    lines: Vec<Line>,
    /// The length of the path of its directory, with the `/`.
    base_len: usize,
}

impl Frame {
    /// `read_attr_from_buf`.
    ///
    /// * `base_len`: the length of the path of the file's directory.
    /// * `macros`: whether the file may define macros.
    fn parse(data: &[u8], base_len: usize, macros: bool) -> Self {
        let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
        let data = if data.len() < MAX_FILE { data } else { b"" };
        let lines = data.split(|&byte| byte == b'\n');
        let lines = lines.filter_map(|line| Line::parse(line, macros));
        Self {
            lines: lines.collect(),
            base_len,
        }
    }
}

impl Line {
    /// `parse_attr_line`: `None` if there is nothing in the line, or if git
    /// would ignore it.
    fn parse(line: &[u8], macros: bool) -> Option<Self> {
        let end = line.iter().position(|&byte| byte == 0);
        let line = &line[..end.unwrap_or(line.len())];
        let text = trim_start(line);
        if text.is_empty() || text.starts_with(b"#") || line.len() >= MAX_LINE {
            return None;
        }
        let (name, rest) = match unquote_c_style(text) {
            Some(quoted) => quoted,
            None => {
                let (name, rest) = split_word(text);
                (name.to_vec(), rest)
            }
        };
        let macro_name = name.strip_prefix(MACRO_PREFIX);
        let target = match macro_name.filter(|name| !name.is_empty()) {
            Some(name) => {
                let (name, _) = split_word(trim_start(name));
                Target::Macro(valid_name(name).filter(|_| macros)?.into())
            }
            None => Target::Paths(Some(Pattern::parse(&name)).filter(|pattern| !pattern.negative)?),
        };
        let words = rest.split(|byte| BLANK.contains(byte));
        let words = words.filter(|word| !word.is_empty());
        let states = words.map(parse_state).collect::<Option<_>>()?;
        Some(Self { target, states })
    }
}

/// `parse_attr`: `text`, `-text`, `!text` or `text=auto`.
fn parse_state(word: &[u8]) -> Option<Assignment> {
    let equals = word.iter().position(|&byte| byte == b'=');
    let (name, value) = match equals {
        Some(at) => (&word[..at], Some(&word[at + 1..])),
        None => (word, None),
    };
    let (name, state) = match (name, value) {
        ([b'-', name @ ..], _) => (name, AttrState::Unset),
        ([b'!', name @ ..], _) => (name, AttrState::Unspecified),
        (name, Some(value)) => (name, AttrState::Value(value.into())),
        (name, None) => (name, AttrState::Set),
    };
    Some((valid_name(name)?.into(), state))
}

/// `attr_name_valid` and `attr_name_reserved`.
fn valid_name(name: &[u8]) -> Option<&[u8]> {
    let is_valid = |byte: &u8| byte.is_ascii_alphanumeric() || b"-._".contains(byte);
    let is_name = !name.is_empty() && name[0] != b'-' && name.iter().all(is_valid);
    (is_name && !name.starts_with(b"builtin_")).then_some(name)
}

fn trim_start(text: &[u8]) -> &[u8] {
    let start = text.iter().position(|byte| !BLANK.contains(byte));
    &text[start.unwrap_or(text.len())..]
}

/// The text up to the first blank, and the rest.
fn split_word(text: &[u8]) -> (&[u8], &[u8]) {
    let end = text.iter().position(|byte| BLANK.contains(byte));
    text.split_at(end.unwrap_or(text.len()))
}

/// `collect_some_attrs`: what the files say about a path.
///
/// * `frames`: the files, the most important first.
fn collect(frames: &[Frame], path: &[u8], ignore_case: bool) -> Attributes {
    let lines = || {
        let frames = frames.iter();
        frames.flat_map(|frame| frame.lines.iter().rev().map(move |line| (frame, line)))
    };
    let mut macros: HashMap<&[u8], &[Assignment]> = HashMap::new();
    for (_, line) in lines() {
        if let Target::Macro(name) = &line.target {
            macros.entry(name).or_insert(&line.states);
        }
    }
    let mut found = HashMap::new();
    for (frame, line) in lines() {
        let applies = match &line.target {
            Target::Paths(pattern) => pattern.matches(&path[frame.base_len..], false, ignore_case),
            Target::Macro(_) => false,
        };
        // `fill_one`: the last state counts, and that of a macro before those
        // that it stands for.
        let mut todo: Vec<_> = line.states.iter().filter(|_| applies).collect();
        while let Some((name, state)) = todo.pop() {
            if found.contains_key(name) {
                continue;
            }
            found.insert(name.clone(), state.clone());
            let states = macros.get(&name[..]).filter(|_| *state == AttrState::Set);
            todo.extend(states.into_iter().copied().flatten());
        }
    }
    Attributes(found)
}

impl<O: ObjectStore, R: RefStore> Repository<O, R> {
    /// `git_check_attr` for a file that is to be stored: its attributes.
    ///
    /// * `index`: the index, whose `.gitattributes` count where the work tree
    ///   has none.
    /// * `path`: the path from the top of the work tree. The file need not
    ///   exist.
    ///
    /// Like git, this leaves out files that cannot be read, and lines that
    /// are not valid. It reads the files each time. Fails with
    /// [`io::ErrorKind::Unsupported`] if `attr.tree` is set.
    #[maybe_async::maybe_async]
    pub async fn attributes(&self, index: &IndexState, path: &[u8]) -> io::Result<Attributes> {
        let conversion = self.conversion();
        if conversion.attributes_tree.is_some() {
            return Err(unsupported("attr.tree is not supported"));
        }
        let mut frames = Vec::new();
        let info = self.git_dir().join("info/attributes");
        frames.extend(read_file(&info, 0, true).await);

        let slashes = path.iter().enumerate().filter(|&(_, &byte)| byte == b'/');
        let mut dirs: Vec<_> = slashes.map(|(end, _)| end + 1).collect();
        dirs.insert(0, 0);
        for base_len in dirs.into_iter().rev() {
            let name = [&path[..base_len], b".gitattributes"].concat();
            let macros = base_len == 0;
            let file = worktree_path(self.worktree(), &name);
            let is_link = fs::symlink_metadata(&file).await;
            let is_link = is_link.is_ok_and(|file| file.is_symlink());
            let frame = if is_link {
                None
            } else {
                read_file(&file, base_len, macros).await
            };
            if frame.is_some() {
                frames.extend(frame);
                continue;
            }
            if index.sparse_dir_of(&name).is_some() {
                return Err(unsupported(
                    "attributes in a sparse index are not supported",
                ));
            }
            let data = index.read_blob(self, &name).await?;
            frames.extend(data.map(|data| Frame::parse(&data, base_len, macros)));
        }

        for file in conversion.attributes_files.iter().rev() {
            frames.extend(read_file(&self.worktree().join(file), 0, true).await);
        }
        frames.push(Frame::parse(BUILTIN, 0, true));
        Ok(collect(&frames, path, self.index_config().ignore_case))
    }
}

/// `read_attr_from_file`: `None` if the file cannot be read.
#[maybe_async::maybe_async]
async fn read_file(file: &Path, base_len: usize, macros: bool) -> Option<Frame> {
    let data = fs::read(file).await.ok()?;
    Some(Frame::parse(&data, base_len, macros))
}
