//! A git `objects` directory and its alternates, from `odb/source-files.c`.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use super::pack::Pack;
use super::{Object, ObjectStore, ObjectType, OidPrefix, corrupt, hash_object, loose};
use crate::hash::{HashAlgo, ObjectId};
use crate::tempfile::fs;

/// How deep alternates may refer to further alternates.
const MAX_ALTERNATE_DEPTH: usize = 5;

/// `struct odb_source_files`: the objects in a git `objects` directory and
/// its alternates.
///
/// Objects are read from packs and loose files, and written as loose files.
/// The list of packs is kept, and read again when an object is not found,
/// so changes by a running `git repack` are noticed.
///
/// # Behavior to know about
///
/// - **Incomplete searches are errors.** If an object is not found and a
///   pack or alternate could not be searched, the methods return an error
///   that names it. Git prints a message and treats the object as missing.
/// - **The repository's configuration is not read.** Loose objects get the
///   permissions the umask gives, compression level 1 and no `fsync`, which
///   are git's defaults. With `core.sharedRepository` set, new objects and
///   their directories do not get the group's permissions.
/// - **Refs are not read.** Objects replaced through `refs/replace/` are
///   returned as they are stored.
/// - **Nothing is fetched.** Objects that a partial clone left out are
///   missing.
/// - **Contents are not verified.** Reading does not check them against the
///   ID, and writing does not check that they are valid for the type.
pub struct FileStore {
    objects_dir: PathBuf,
    algo: HashAlgo,
    layout: Mutex<Arc<Layout>>,
}

/// What the last scan of the directories found.
#[derive(Default)]
struct Layout {
    /// The object directories, the store's own first.
    dirs: Vec<PathBuf>,
    /// The packs of all directories, in that order and newest first.
    packs: Vec<Arc<Pack>>,
    /// Packs and alternates that could not be used.
    problems: Vec<String>,
}

/// An object that was found, and its contents if they were asked for.
struct Found(Option<Object>);

impl FileStore {
    /// `odb_new`: open an object directory.
    ///
    /// * `objects_dir`: the directory, usually `.git/objects`. It must
    ///   exist.
    /// * `algo`: the repository's hash algorithm.
    ///
    /// Damaged packs and missing alternates are no error here. They are
    /// reported when an object is not found anywhere else.
    #[maybe_async::maybe_async]
    pub async fn open(objects_dir: &Path, algo: HashAlgo) -> io::Result<Self> {
        let store = Self {
            objects_dir: fs::canonicalize(objects_dir).await?,
            algo,
            layout: Mutex::default(),
        };
        if !fs::metadata(&store.objects_dir).await?.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        store.scan().await;
        Ok(store)
    }

    /// The object directory, absolute and without symbolic links.
    pub fn objects_dir(&self) -> &Path {
        &self.objects_dir
    }

    fn layout(&self) -> Arc<Layout> {
        let layout = self.layout.lock();
        Arc::clone(&layout.unwrap_or_else(PoisonError::into_inner))
    }

    /// `odb_reprepare`: look for alternates and packs again. Packs that are
    /// already open are kept if they still exist.
    #[maybe_async::maybe_async]
    async fn scan(&self) -> Arc<Layout> {
        let old = self.layout();
        let mut new = Layout::default();
        new.add_dirs(&self.objects_dir).await;
        for dir in new.dirs.clone() {
            new.add_packs(&dir, self.algo, &old.packs).await;
        }
        let new = Arc::new(new);
        *self.layout.lock().unwrap_or_else(PoisonError::into_inner) = Arc::clone(&new);
        new
    }

    /// `odb_read_object_info_extended`: look in every pack and then for
    /// loose files, and once more after a new scan.
    ///
    /// * `contents`: whether to read the object, not only find it.
    ///
    /// A damaged copy is skipped. It is only an error if there is no other.
    #[maybe_async::maybe_async]
    async fn find(&self, oid: &ObjectId, contents: bool) -> io::Result<Option<Found>> {
        self.check_algo(oid)?;
        let mut failure = None;
        let mut layout = self.layout();
        for rescan in [false, true] {
            if rescan {
                layout = self.scan().await;
            }
            for pack in &layout.packs {
                let found = if contents {
                    pack.read(oid).map(|object| object.map(|o| Found(Some(o))))
                } else {
                    Ok(pack.contains(oid).then_some(Found(None)))
                };
                match found {
                    Ok(None) => {}
                    Ok(found) => return Ok(found),
                    Err(e) => failure = failure.or(Some(e)),
                }
            }
            for dir in &layout.dirs {
                let found = if contents {
                    let object = loose::read(dir, oid).await;
                    object.map(|object| object.map(|o| Found(Some(o))))
                } else {
                    let exists = loose::exists(dir, oid).await;
                    exists.map(|exists| exists.then_some(Found(None)))
                };
                match found {
                    Ok(None) => {}
                    Ok(found) => return Ok(found),
                    Err(e) => failure = failure.or(Some(e)),
                }
            }
        }
        match (failure, layout.problems.as_slice()) {
            (Some(e), _) => Err(e),
            (None, []) => Ok(None),
            (None, problems) => Err(corrupt(format!(
                "object {oid} not found, but not everything could be searched: {}",
                problems.join("; ")
            ))),
        }
    }

    /// `odb_freshen_object`: update the time of a stored object, so that
    /// `git prune` keeps it. `None` if it has to be written instead.
    #[maybe_async::maybe_async]
    async fn freshen(&self, oid: &ObjectId) -> Option<()> {
        let layout = self.layout();
        let packs = layout.packs.iter();
        let packs = packs.filter(|pack| !pack.is_cruft() && pack.contains(oid));
        let packs = packs.map(|pack| pack.path().to_owned());
        let loose = layout.dirs.iter().map(|dir| loose::path(dir, oid));
        for path in packs.chain(loose) {
            if touch(&path).await.is_ok() {
                return Some(());
            }
        }
        None
    }

    fn check_algo(&self, oid: &ObjectId) -> io::Result<()> {
        if oid.hash_algo() == Some(self.algo) {
            return Ok(());
        }
        let message = format!("{oid} is not a {} object ID", self.algo.name());
        Err(io::Error::new(io::ErrorKind::InvalidInput, message))
    }
}

#[maybe_async::maybe_async(AFIT)]
impl ObjectStore for FileStore {
    fn hash_algo(&self) -> HashAlgo {
        self.algo
    }

    async fn has_object(&self, oid: &ObjectId) -> io::Result<bool> {
        Ok(self.find(oid, false).await?.is_some())
    }

    async fn read_object(&self, oid: &ObjectId) -> io::Result<Option<Object>> {
        Ok(self.find(oid, true).await?.and_then(|Found(object)| object))
    }

    /// This always looks for new packs, as a short ID must not seem unique
    /// because one is missing. Git does so only if nothing is found. Packs
    /// that cannot be used are ignored, as in git.
    async fn find_prefix(&self, prefix: &OidPrefix) -> io::Result<Vec<ObjectId>> {
        self.check_algo(prefix.first())?;
        let layout = self.scan().await;
        let packed = layout
            .packs
            .iter()
            .flat_map(|pack| pack.with_prefix(prefix));
        let mut found: Vec<_> = packed.collect();
        for dir in &layout.dirs {
            found.extend(loose::with_prefix(dir, self.algo, prefix).await?);
        }
        found.sort_unstable();
        found.dedup();
        Ok(found)
    }

    async fn object_type(&self, oid: &ObjectId) -> io::Result<Option<ObjectType>> {
        self.check_algo(oid)?;
        let layout = self.layout();
        let packed = layout.packs.iter().map(|pack| pack.object_type(oid));
        if let Some(kind) = packed.filter_map(Result::ok).flatten().next() {
            return Ok(Some(kind));
        }
        Ok(self.read_object(oid).await?.map(|(kind, _)| kind))
    }

    async fn approximate_count(&self) -> io::Result<usize> {
        let layout = self.layout();
        let mut count = layout.packs.iter().map(|pack| pack.count()).sum();
        for dir in &layout.dirs {
            count += loose::approximate_count(dir, self.algo).await?;
        }
        Ok(count)
    }

    async fn write_object(&self, kind: ObjectType, data: &[u8]) -> io::Result<ObjectId> {
        let oid = hash_object(self.algo, kind, data);
        if self.freshen(&oid).await.is_none() {
            loose::write(&self.objects_dir, &oid, kind, data).await?;
        }
        Ok(oid)
    }
}

impl Layout {
    /// `prepare_alternates`: add a directory, its alternates, and theirs.
    #[maybe_async::maybe_async]
    async fn add_dirs(&mut self, objects_dir: &Path) {
        let mut seen = HashSet::new();
        let mut pending = vec![(objects_dir.to_owned(), 0)];
        while let Some((path, depth)) = pending.pop() {
            let dir = match fs::canonicalize(&path).await {
                Ok(dir) => dir,
                Err(e) => {
                    self.problem(&path, e);
                    continue;
                }
            };
            if !seen.insert(dir.clone()) {
                continue;
            }
            let list = dir.join("info/alternates");
            match fs::read(&list).await {
                Ok(_) if depth > MAX_ALTERNATE_DEPTH => {
                    self.problem(&list, "alternates are nested too deep");
                }
                Ok(text) => {
                    let alternates = parse_alternates(&text).into_iter().rev();
                    pending.extend(alternates.map(|path| (dir.join(path), depth + 1)));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => self.problem(&list, e),
            }
            self.dirs.push(dir);
        }
    }

    /// `prepare_packed_git_one`: add the packs of one directory.
    ///
    /// * `open`: packs that need not be opened again.
    #[maybe_async::maybe_async]
    async fn add_packs(&mut self, dir: &Path, algo: HashAlgo, open: &[Arc<Pack>]) {
        let dir = dir.join("pack");
        let names = match fs::file_names(&dir).await {
            Ok(names) => names,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return,
            Err(e) => return self.problem(&dir, e),
        };
        let first = self.packs.len();
        for path in names.iter().map(|name| dir.join(name)) {
            if path.extension().is_none_or(|extension| extension != "idx") {
                continue;
            }
            let pack_path = path.with_extension("pack");
            if let Some(pack) = open.iter().find(|pack| pack.path() == pack_path) {
                self.packs.push(Arc::clone(pack));
                continue;
            }
            match Pack::open(&path, algo).await {
                Ok(pack) => self.packs.push(Arc::new(pack)),
                // Deleted since the directory was read.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => self.problem(&path, e),
            }
        }
        self.packs[first..].sort_by_key(|pack| std::cmp::Reverse(pack.modified()));
    }

    fn problem(&mut self, path: &Path, reason: impl std::fmt::Display) {
        self.problems.push(format!("{}: {reason}", path.display()));
    }
}

/// `freshen_file`: set the modification time to now.
#[maybe_async::maybe_async]
async fn touch(path: &Path) -> io::Result<()> {
    fs::open_std(path).await?.set_modified(SystemTime::now())
}

/// `parse_alternates`: the paths in an `info/alternates` file.
fn parse_alternates(text: &[u8]) -> Vec<PathBuf> {
    text.split(|&b| b == b'\n')
        .filter(|line| !line.is_empty() && !line.starts_with(b"#"))
        .map(|line| to_path(unquote(line).unwrap_or_else(|| line.to_vec())))
        .collect()
}

fn to_path(bytes: Vec<u8>) -> PathBuf {
    #[cfg(unix)]
    let path = <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes);
    #[cfg(not(unix))]
    let path = String::from_utf8_lossy(&bytes).into_owned();
    PathBuf::from(path)
}

/// `unquote_c_style`: the contents of a line that is one quoted string, or
/// `None` if it is not.
fn unquote(line: &[u8]) -> Option<Vec<u8>> {
    let mut rest = line.strip_prefix(b"\"")?.strip_suffix(b"\"")?;
    let mut out = Vec::with_capacity(rest.len());
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        if byte == b'"' {
            return None;
        }
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        let (&escape, tail) = rest.split_first()?;
        rest = tail;
        out.push(match escape {
            b'a' => 0x07,
            b'b' => 0x08,
            b'f' => 0x0c,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'v' => 0x0b,
            b'\\' | b'"' => escape,
            b'0'..=b'3' => {
                let (digits, tail) = rest.split_at_checked(2)?;
                rest = tail;
                digits.iter().try_fold(escape - b'0', |value, digit| {
                    matches!(digit, b'0'..=b'7').then(|| value << 3 | (digit - b'0'))
                })?
            }
            _ => return None,
        });
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{PathBuf, parse_alternates};

    #[test]
    fn alternates_are_unquoted() {
        let text = br#"/a b
# comment

"/tab\there\\\303\251"
"/open
"/bad\q"
../rel"#;
        let expected = ["/a b", "/tab\there\\é", "\"/open", "\"/bad\\q\"", "../rel"];
        assert_eq!(parse_alternates(text), expected.map(PathBuf::from));
    }
}
