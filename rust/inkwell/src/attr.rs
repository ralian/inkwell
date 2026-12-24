//! What `.gitattributes` files say about a path, from `attr.c`.
//!
//! [`Repository::attributes`] looks a path up, and [`AttrFiles`] many. `plan/convert.md` lists what
//! differs from git.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;

use crate::convert::unsupported;
use crate::dir::ignore::Pattern;
use crate::odb::{FileStore, ObjectStore};
use crate::parse::unquote_c_style;
use crate::read_cache::{IndexRepository, IndexState, create_ce_mode, worktree_path};
use crate::refs::{FileRefStore, RefStore};
use crate::repository::Repository;
use crate::statinfo::Stat;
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
        self.state(name.as_bytes())
    }

    pub(crate) fn state(&self, name: &[u8]) -> &AttrState {
        const UNSPECIFIED: &AttrState = &AttrState::Unspecified;
        self.0.get(name).unwrap_or(UNSPECIFIED)
    }

    /// `git_all_attrs`: the attributes that are specified, in no particular
    /// order.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &AttrState)> {
        let all = self.0.iter().map(|(name, state)| (&name[..], state));
        all.filter(|(_, state)| **state != AttrState::Unspecified)
    }
}

/// `struct attr_state`: an attribute and its new state.
pub(crate) type Assignment = (Vec<u8>, AttrState);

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

/// `attr_name_valid`.
pub(crate) fn is_valid_name(name: &[u8]) -> bool {
    let is_valid = |byte: &u8| byte.is_ascii_alphanumeric() || b"-._".contains(byte);
    !name.is_empty() && name[0] != b'-' && name.iter().all(is_valid)
}

/// The name, unless it may not be used in a file (`attr_name_reserved`).
fn valid_name(name: &[u8]) -> Option<&[u8]> {
    (is_valid_name(name) && !name.starts_with(b"builtin_")).then_some(name)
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
fn collect(frames: &[&Frame], path: &[u8], ignore_case: bool) -> Attributes {
    let lines = || {
        let frames = frames.iter().copied();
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
    /// are not valid. It reads the files each time; [`AttrFiles`] does not.
    /// Fails with [`io::ErrorKind::Unsupported`] if `attr.tree` is set.
    #[maybe_async::maybe_async]
    pub async fn attributes(&self, index: &IndexState, path: &[u8]) -> io::Result<Attributes> {
        AttrFiles::new(self, index).attributes(path).await
    }
}

/// The attributes files of a repository, to look up many paths. Each file is
/// read once, when it is first needed, so later changes are not noticed.
pub struct AttrFiles<'a, O = FileStore, R = FileRefStore> {
    repo: &'a Repository<O, R>,
    index: &'a IndexState,
    /// Those that apply everywhere, once they are read.
    global: Option<GlobalFrames>,
    /// The `.gitattributes` of each directory, if it has one. The path is
    /// empty, or has a `/` at the end.
    dirs: HashMap<Vec<u8>, Option<Frame>>,
    /// `GIT_ATTR_CHECKOUT`: the index comes first, and these files are about to
    /// be removed.
    checkout: Option<&'a HashSet<Vec<u8>>>,
}

struct GlobalFrames {
    /// `info/attributes`, which counts more than any `.gitattributes`.
    info: Option<Frame>,
    /// The others, the most important first.
    rest: Vec<Frame>,
}

impl<'a, O: ObjectStore, R: RefStore> AttrFiles<'a, O, R> {
    /// * `repo`: the repository.
    /// * `index`: its index, whose `.gitattributes` count where the work tree
    ///   has none.
    pub fn new(repo: &'a Repository<O, R>, index: &'a IndexState) -> Self {
        Self {
            repo,
            index,
            global: None,
            dirs: HashMap::new(),
            checkout: None,
        }
    }

    /// `git_attr_set_direction(GIT_ATTR_CHECKOUT)`: the attributes for writing
    /// files. A `.gitattributes` in the index counts more than the file.
    ///
    /// * `index`: the index after the checkout.
    /// * `removed`: the files that the checkout removes.
    pub(crate) fn for_checkout(
        repo: &'a Repository<O, R>,
        index: &'a IndexState,
        removed: &'a HashSet<Vec<u8>>,
    ) -> Self {
        Self {
            checkout: Some(removed),
            ..Self::new(repo, index)
        }
    }

    /// The same as [`Repository::attributes`].
    ///
    /// * `path`: the path from the top of the work tree. The file need not
    ///   exist.
    #[maybe_async::maybe_async]
    pub async fn attributes(&mut self, path: &[u8]) -> io::Result<Attributes> {
        if self.repo.conversion().attributes_tree.is_some() {
            return Err(unsupported("attr.tree is not supported"));
        }
        if self.global.is_none() {
            self.global = Some(self.read_global().await);
        }
        let slashes = path.iter().enumerate().filter(|&(_, &byte)| byte == b'/');
        let mut dirs = vec![&path[..0]];
        dirs.extend(slashes.map(|(end, _)| &path[..=end]));
        for &dir in &dirs {
            if !self.dirs.contains_key(dir) {
                let frame = self.read_dir(dir).await?;
                self.dirs.insert(dir.into(), frame);
            }
        }

        let info = self.global.iter().filter_map(|global| global.info.as_ref());
        let dirs = dirs.iter().rev();
        let dirs = dirs.filter_map(|&dir| self.dirs.get(dir)?.as_ref());
        let rest = self.global.iter().flat_map(|global| &global.rest);
        let frames: Vec<_> = info.chain(dirs).chain(rest).collect();
        Ok(collect(&frames, path, self.repo.index_config().ignore_case))
    }

    #[maybe_async::maybe_async]
    async fn read_global(&self) -> GlobalFrames {
        let info = self.repo.git_dir().join("info/attributes");
        let mut rest = Vec::new();
        for file in self.repo.conversion().attributes_files.iter().rev() {
            rest.extend(read_file(&self.repo.worktree().join(file), 0, true).await);
        }
        rest.push(Frame::parse(BUILTIN, 0, true));
        GlobalFrames {
            info: read_file(&info, 0, true).await,
            rest,
        }
    }

    /// `read_attr`: the `.gitattributes` of a directory.
    #[maybe_async::maybe_async]
    async fn read_dir(&self, dir: &[u8]) -> io::Result<Option<Frame>> {
        let name = [dir, b".gitattributes"].concat();
        if let Some(removed) = self.checkout {
            let staged = self.read_staged(&name, dir.len()).await?;
            if staged.is_some() || removed.contains(&name) {
                return Ok(staged);
            }
            return Ok(self.read_worktree(&name, dir.len()).await);
        }
        match self.read_worktree(&name, dir.len()).await {
            Some(frame) => Ok(Some(frame)),
            None => self.read_staged(&name, dir.len()).await,
        }
    }

    /// `read_attr_from_file` for a `.gitattributes`, which may not be a
    /// symbolic link.
    #[maybe_async::maybe_async]
    async fn read_worktree(&self, name: &[u8], base_len: usize) -> Option<Frame> {
        let file = worktree_path(self.repo.worktree(), name);
        let metadata = fs::symlink_metadata(&file).await;
        if metadata.is_ok_and(|file| file.is_symlink()) {
            return None;
        }
        read_file(&file, base_len, base_len == 0).await
    }

    /// `read_attr_from_index`
    #[maybe_async::maybe_async]
    async fn read_staged(&self, name: &[u8], base_len: usize) -> io::Result<Option<Frame>> {
        if self.index.sparse_dir_of(name).is_some() {
            return Err(unsupported(
                "attributes in a sparse index are not supported",
            ));
        }
        let data = self.index.read_blob(self.repo, name).await?;
        Ok(data.map(|data| Frame::parse(&data, base_len, base_len == 0)))
    }

    /// `builtin_object_mode_attr`: the value of `builtin_objectmode`, which
    /// [`Attributes`] does not have: the mode of the file, such as `100644`.
    ///
    /// * `path`: the path from the top of the work tree. It must exist there.
    #[maybe_async::maybe_async]
    pub(crate) async fn object_mode(&self, path: &[u8]) -> io::Result<AttrState> {
        let file = worktree_path(self.repo.worktree(), path);
        let metadata = fs::symlink_metadata(&file).await.map_err(|error| {
            let message = format!("unable to stat '{}': {error}", path.escape_ascii());
            io::Error::new(error.kind(), message)
        })?;
        let mut mode = create_ce_mode(Stat::from(&metadata).mode);
        if metadata.is_dir() {
            let is_module = match self.index.name_pos(path) {
                Ok(pos) => self.index.entries()[pos].is_gitlink(),
                Err(_) => self.repo.resolve_gitlink(path).await?.is_some(),
            };
            mode = if is_module { 0o160000 } else { 0o040000 };
        }
        Ok(AttrState::Value(format!("{mode:06o}").into_bytes()))
    }
}

/// `read_attr_from_file`: `None` if the file cannot be read.
#[maybe_async::maybe_async]
async fn read_file(file: &Path, base_len: usize, macros: bool) -> Option<Frame> {
    let data = fs::read(file).await.ok()?;
    Some(Frame::parse(&data, base_len, macros))
}
