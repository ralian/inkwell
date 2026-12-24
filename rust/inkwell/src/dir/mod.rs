//! Finding files that are not in the index, from `dir.c`.
//!
//! [`find_untracked`] walks the work tree as `git add` does. `plan/dir.md`
//! lists what differs from git.

pub(crate) mod ignore;

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::attr::AttrFiles;
use crate::config::{Config, ConfigEnv, ConfigError, is_missing, path_to_bytes};
use crate::convert::unsupported;
use crate::odb::ObjectStore;
use crate::pathspec::{MatchKind, Pathspec, Seen, Target};
use crate::read_cache::{
    CE_SKIP_WORKTREE, IndexRepository, IndexState, LeadingDirs, worktree_path,
};
use crate::refs::RefStore;
use crate::repository::Repository;
use crate::setup::is_nonbare_repository;
use crate::tempfile::fs;

use ignore::Patterns;

/// The largest ignore file that git reads (`PATTERN_MAX_FILE_SIZE`).
const MAX_IGNORE_FILE: usize = 100 << 20;

/// `setup_standard_excludes`: which files are ignored.
///
/// The `.gitignore` files of the work tree and `info/exclude` always count.
/// The default has nothing else.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Excludes {
    /// `core.excludesFile`: the user's ignore file. It may not exist. A
    /// relative path starts at the top of the work tree.
    pub user_file: Option<PathBuf>,
}

impl Excludes {
    /// Take the settings from a configuration.
    ///
    /// * `config`: the repository's configuration.
    /// * `env`: where the user's ignore file is by default.
    #[maybe_async::maybe_async]
    pub async fn from_config(config: &Config, env: &ConfigEnv) -> Result<Self, ConfigError> {
        let file = config.path("core.excludesfile", env).await?;
        let file = file.or_else(|| env.global_ignore.clone());
        Ok(Self {
            user_file: file.filter(|file| !file.as_os_str().is_empty()),
        })
    }
}

/// What [`find_untracked`] found. Paths start at the top of the work tree.
#[derive(Debug, Default)]
pub struct Untracked {
    /// The files and symbolic links that are not in the index and match the
    /// pathspec, sorted. A path that ends in `/` is another repository.
    pub paths: Vec<Vec<u8>>,
    /// What was left out because it is ignored, although a pathspec names it
    /// or something in it without a wildcard, sorted. `git add` then fails.
    pub ignored: Vec<Vec<u8>>,
    /// Directories and ignore files that could not be read. Git warns about
    /// these and goes on without them.
    pub problems: Vec<(PathBuf, io::Error)>,
}

/// `enum path_treatment`: what to do with a path.
enum Treatment {
    /// `path_none`: nothing.
    Skip,
    /// `path_excluded`: it is ignored.
    Ignored,
    /// `path_untracked`: it is one of the results.
    Untracked,
    /// `path_recurse`: look into the directory.
    Search,
}

/// `struct exclude_stack`: a directory to be searched.
struct Dir {
    /// Its path, empty or with a `/` at the end.
    path: Vec<u8>,
    /// The position of its patterns in [`Walk::levels`].
    level: Option<usize>,
}

/// The patterns of one `.gitignore`.
struct Level {
    patterns: Patterns,
    /// The length of the path of its directory.
    base_len: usize,
    /// The level of the next directory above that has patterns.
    parent: Option<usize>,
}

/// `struct dir_struct`.
struct Walk<'a, O, R> {
    repo: &'a Repository<O, R>,
    index: &'a IndexState,
    pathspec: &'a Pathspec,
    attributes: AttrFiles<'a, O, R>,
    /// Whether `.gitignore` files count.
    ignores: bool,
    /// `EXC_DIRS`.
    levels: Vec<Level>,
    /// `EXC_FILE`, the most important first.
    files: Vec<Patterns>,
    found: Untracked,
}

/// `fill_directory` with `DIR_COLLECT_IGNORED`, and `prune_directory`: the
/// files in the work tree that are not in the index.
///
/// * `repo`: the repository.
/// * `index`: its index.
/// * `pathspec`: which files to look for.
/// * `excludes`: which files are ignored, or `None` to ignore nothing, as
///   `git add --force` does.
/// * `seen`: the pathspecs that match a result are marked here; see
///   [`Pathspec::matches_and_mark`].
///
/// Fails with [`io::ErrorKind::Unsupported`] if `core.ignoreCase` is set, or
/// if it comes to a directory that a sparse index has only as a whole.
#[maybe_async::maybe_async]
pub async fn find_untracked<O: ObjectStore, R: RefStore>(
    repo: &Repository<O, R>,
    index: &IndexState,
    pathspec: &Pathspec,
    excludes: Option<&Excludes>,
    seen: &mut Seen,
) -> io::Result<Untracked> {
    if repo.index_config().ignore_case {
        return Err(unsupported("core.ignoreCase is not supported"));
    }
    let mut walk = Walk {
        repo,
        index,
        pathspec,
        attributes: AttrFiles::new(repo, index),
        ignores: excludes.is_some(),
        levels: Vec::new(),
        files: Vec::new(),
        found: Untracked::default(),
    };
    if let Some(excludes) = excludes {
        walk.read_exclude_files(excludes).await?;
    }
    if let Some(start) = walk.start().await? {
        walk.search(start).await?;
    }
    let mut found = walk.found;
    let files = &mut walk.attributes;
    for path in std::mem::take(&mut found.paths) {
        let (name, target) = match path.strip_suffix(b"/") {
            Some(dir) => (dir, Target::Directory),
            None => (&path[..], Target::File),
        };
        let kind = pathspec.matches_and_mark(name, target, files, seen).await?;
        if kind.is_some() {
            found.paths.push(path);
        }
    }
    found.paths.sort_unstable();
    found.ignored.sort_unstable();
    Ok(found)
}

/// `is_excluded`: tells which paths are ignored, for paths that need not come
/// in any order.
pub(crate) struct IgnoreRules<'a, O, R> {
    walk: Walk<'a, O, R>,
    /// The directories that were looked at, with a `/` at the end: the level of
    /// their patterns, or `None` if they are ignored.
    dirs: HashMap<Vec<u8>, Option<Option<usize>>>,
}

#[maybe_async::maybe_async]
impl<'a, O: ObjectStore, R: RefStore> IgnoreRules<'a, O, R> {
    /// * `repo`: the repository.
    /// * `index`: its index.
    /// * `pathspec`: one that matches everything.
    /// * `excludes`: which files are ignored.
    pub async fn new(
        repo: &'a Repository<O, R>,
        index: &'a IndexState,
        pathspec: &'a Pathspec,
        excludes: &Excludes,
    ) -> io::Result<Self> {
        let mut walk = Walk {
            repo,
            index,
            pathspec,
            attributes: AttrFiles::new(repo, index),
            ignores: true,
            levels: Vec::new(),
            files: Vec::new(),
            found: Untracked::default(),
        };
        walk.read_exclude_files(excludes).await?;
        let top = walk.enter(Vec::new(), None).await?;
        let dirs = HashMap::from([(Vec::new(), Some(top.level))]);
        Ok(Self { walk, dirs })
    }

    /// Whether a path or a directory above it is ignored.
    ///
    /// * `path`: the path, without a `/` at the end.
    /// * `is_dir`: whether it is a directory.
    pub async fn is_ignored(&mut self, path: &[u8], is_dir: bool) -> io::Result<bool> {
        let mut level = self.dirs.get(&b""[..]).copied().flatten().flatten();
        let ends = path.iter().enumerate().filter(|&(_, &byte)| byte == b'/');
        for (end, _) in ends {
            let dir = &path[..=end];
            let known = match self.dirs.get(dir) {
                Some(known) => *known,
                None => {
                    let ignored = self.walk.is_ignored(&path[..end], true, level);
                    let entered = match ignored {
                        true => None,
                        false => Some(self.walk.enter(dir.to_vec(), level).await?.level),
                    };
                    self.dirs.insert(dir.to_vec(), entered);
                    entered
                }
            };
            match known {
                Some(next) => level = next,
                None => return Ok(true),
            }
        }
        Ok(self.walk.is_ignored(path, is_dir, level))
    }
}

#[maybe_async::maybe_async]
impl<O: ObjectStore, R: RefStore> Walk<'_, O, R> {
    /// Read `info/exclude` and the user's ignore file.
    async fn read_exclude_files(&mut self, excludes: &Excludes) -> io::Result<()> {
        let info = self.repo.git_dir().join("info/exclude");
        let user = excludes.user_file.as_ref();
        let user = user.map(|file| self.repo.worktree().join(file));
        for file in std::iter::once(info).chain(user) {
            match read_patterns(&file).await {
                Ok(patterns) => self.files.push(patterns),
                Err(error) if is_missing(&error) => {}
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    self.found.problems.push((file, error));
                }
                Err(error) => {
                    let message = format!("cannot use {} as an exclude file", file.display());
                    return Err(io::Error::new(error.kind(), format!("{message}: {error}")));
                }
            }
        }
        Ok(())
    }

    /// `treat_leading_path`: the directory that everything the pathspec can
    /// match is in, or `None` if there is nothing to search.
    async fn start(&mut self) -> io::Result<Option<Dir>> {
        let prefix = self.pathspec.common_prefix();
        let worktree = self.repo.worktree();
        if LeadingDirs::default().has_symlink(worktree, prefix).await {
            return Ok(None);
        }
        let mut dir = self.enter(Vec::new(), None).await?;
        let ends = prefix.iter().enumerate().filter(|&(_, &byte)| byte == b'/');
        for (end, _) in ends {
            let path = &prefix[..end];
            let metadata = fs::symlink_metadata(&worktree_path(worktree, path)).await;
            if !metadata.is_ok_and(|metadata| metadata.is_dir()) {
                return Ok(None);
            }
            match self
                .treat(path.to_vec(), Kind::Directory, dir.level)
                .await?
            {
                Some(path) => dir = self.enter(path, dir.level).await?,
                None => return Ok(None),
            }
        }
        Ok(Some(dir))
    }

    /// `read_directory_recursive`.
    async fn search(&mut self, start: Dir) -> io::Result<()> {
        let mut dirs = vec![start];
        while let Some(dir) = dirs.pop() {
            let real = worktree_path(self.repo.worktree(), &dir.path);
            let entries = match fs::entries(&real).await {
                Ok(entries) => entries,
                Err(error) => {
                    self.found.problems.push((real, error));
                    continue;
                }
            };
            for (name, file_type) in entries {
                let path = [&dir.path[..], &path_to_bytes(Path::new(&name))].concat();
                let kind = if file_type.is_dir() {
                    Kind::Directory
                } else if file_type.is_file() || file_type.is_symlink() {
                    Kind::File
                } else {
                    Kind::Other
                };
                if let Some(path) = self.treat(path, kind, dir.level).await? {
                    dirs.push(self.enter(path, dir.level).await?);
                }
            }
        }
        Ok(())
    }

    /// `prep_exclude`: a directory with the patterns of its `.gitignore`.
    ///
    /// * `path`: its path, empty or with a `/` at the end.
    /// * `parent`: the level of the directory it is in.
    async fn enter(&mut self, path: Vec<u8>, parent: Option<usize>) -> io::Result<Dir> {
        let mut dir = Dir {
            path,
            level: parent,
        };
        if !self.ignores {
            return Ok(dir);
        }
        let name = [&dir.path[..], b".gitignore"].concat();
        let file = worktree_path(self.repo.worktree(), &name);
        let patterns = match self.read_gitignore(&name, &file).await {
            Ok(patterns) => patterns,
            Err(error) => {
                self.found.problems.push((file, error));
                None
            }
        };
        if let Some(patterns) = patterns {
            dir.level = Some(self.levels.len());
            self.levels.push(Level {
                patterns,
                base_len: dir.path.len(),
                parent,
            });
        }
        Ok(dir)
    }

    /// `add_patterns`: read a `.gitignore`, or its blob if a sparse checkout
    /// left it out. Symbolic links are not followed.
    async fn read_gitignore(&self, name: &[u8], file: &Path) -> io::Result<Option<Patterns>> {
        let problem = match fs::symlink_metadata(file).await {
            Ok(metadata) if metadata.is_dir() => return Ok(None),
            Ok(metadata) if metadata.is_symlink() => {
                Some(io::Error::other("symbolic links are not followed"))
            }
            Ok(_) => return read_patterns(file).await.map(Some),
            Err(error) if is_missing(&error) => None,
            Err(error) => Some(error),
        };
        let entry = self.index.name_pos(name).ok();
        let entry = entry.map(|pos| &self.index.entries()[pos]);
        if entry.is_some_and(|entry| entry.has(CE_SKIP_WORKTREE)) {
            let data = self.index.read_blob(self.repo, name).await?;
            return Ok(data.map(|data| Patterns::parse(&data)));
        }
        problem.map_or(Ok(None), Err)
    }

    /// `treat_path` and `add_path_to_appropriate_result_list`: add a path to
    /// the results if it belongs there. Returns the path of a directory that
    /// is to be searched, with a `/` at the end.
    ///
    /// * `path`: the path, without a `/` at the end.
    /// * `kind`: what it is.
    /// * `level`: the level of the directory it is in.
    async fn treat(
        &mut self,
        path: Vec<u8>,
        kind: Kind,
        level: Option<usize>,
    ) -> io::Result<Option<Vec<u8>>> {
        let mut path = path;
        match self.treatment(&path, kind, level).await? {
            Treatment::Skip => {}
            Treatment::Ignored => {
                if self.pathspec.names(&path) && self.index.name_is_other(&path) {
                    self.found.ignored.push(path);
                }
            }
            Treatment::Untracked => {
                path.extend((kind == Kind::Directory).then_some(b'/'));
                self.found.paths.push(path);
            }
            Treatment::Search => {
                path.push(b'/');
                return Ok(Some(path));
            }
        }
        Ok(None)
    }

    async fn treatment(
        &mut self,
        path: &[u8],
        kind: Kind,
        level: Option<usize>,
    ) -> io::Result<Treatment> {
        let name = path.rsplit(|&byte| byte == b'/').next();
        if name == Some(b".git") || !self.pathspec.could_match(path) {
            return Ok(Treatment::Skip);
        }
        let is_dir = kind == Kind::Directory;
        if !is_dir && !self.index.name_is_other(path) {
            return Ok(Treatment::Skip);
        }
        if self.is_ignored(path, is_dir, level) {
            return Ok(Treatment::Ignored);
        }
        match kind {
            Kind::Directory => self.directory_treatment(path).await,
            Kind::File => {
                let files = &mut self.attributes;
                let kind = self.pathspec.matches(path, Target::File, files).await?;
                Ok(kind.map_or(Treatment::Skip, |_| Treatment::Untracked))
            }
            Kind::Other => Ok(Treatment::Skip),
        }
    }

    /// `treat_directory`.
    async fn directory_treatment(&mut self, path: &[u8]) -> io::Result<Treatment> {
        let dir = [path, b"/"].concat();
        let entries = self.index.entries();
        let (Ok(pos) | Err(pos)) = self.index.name_pos(&dir);
        if let Some(entry) = entries
            .get(pos)
            .filter(|entry| entry.name.starts_with(&dir))
        {
            if entry.is_sparse_dir() {
                let path = path.escape_ascii();
                return Err(unsupported(format!(
                    "'{path}' is outside the sparse checkout, which is not supported"
                )));
            }
            return Ok(Treatment::Search);
        }
        if !self.index.name_is_other(path) {
            let (Ok(pos) | Err(pos)) = self.index.name_pos(path);
            let mut entries = entries[pos..].iter().take_while(|entry| entry.name == path);
            if entries.any(|entry| entry.is_gitlink()) {
                return Ok(Treatment::Skip);
            }
        }
        let files = &mut self.attributes;
        let kind = self.pathspec.matches(&dir, Target::Parent, files).await?;
        let Some(kind) = kind else {
            return Ok(Treatment::Skip);
        };
        if self.is_other_repository(path).await {
            // The pathspec could only match something in that repository.
            return Ok(match kind {
                MatchKind::Leading => Treatment::Skip,
                _ => Treatment::Untracked,
            });
        }
        Ok(Treatment::Search)
    }

    /// Whether a directory has a repository, which is not the one in use.
    async fn is_other_repository(&self, path: &[u8]) -> bool {
        let dir = worktree_path(self.repo.worktree(), path);
        if !is_nonbare_repository(&dir).await {
            return false;
        }
        let git_dir = fs::canonicalize(&dir.join(".git")).await;
        !git_dir.is_ok_and(|git_dir| git_dir == self.repo.git_dir())
    }
}

/// What a path is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Directory,
    /// A regular file or a symbolic link.
    File,
    /// Something that git does not store, such as a socket.
    Other,
}

impl<O, R> Walk<'_, O, R> {
    /// `is_excluded`: whether a path in a directory that is not ignored is
    /// ignored.
    fn is_ignored(&self, path: &[u8], is_dir: bool, level: Option<usize>) -> bool {
        let level_at = |level: Option<usize>| level.map(|level| &self.levels[level]);
        let levels = std::iter::successors(level_at(level), |level| level_at(level.parent));
        let mut levels =
            levels.filter_map(|level| level.patterns.decide(&path[level.base_len..], is_dir));
        let files = self.files.iter();
        let mut files = files.filter_map(|patterns| patterns.decide(path, is_dir));
        levels.next().or_else(|| files.next()).unwrap_or(false)
    }
}

#[maybe_async::maybe_async]
async fn read_patterns(file: &Path) -> io::Result<Patterns> {
    let data = fs::read(file).await?;
    if data.len() > MAX_IGNORE_FILE {
        return Err(io::Error::other("the file is too large"));
    }
    Ok(Patterns::parse(&data))
}
