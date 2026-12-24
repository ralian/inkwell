//! What makes a directory a git directory.

use std::io;
use std::path::{Path, PathBuf};

use super::{SetupError, is_missing};
use crate::config::{path_from_bytes, path_to_bytes};
use crate::ctype::is_space;
use crate::hash::HashAlgo;
use crate::tempfile::fs;

/// The longest `.git` file that `read_gitfile_raw` accepts.
const MAX_GITFILE: u64 = 1 << 20;

const UNREADABLE: &str = "error reading the .git file";

/// `read_gitfile_gently`: the git directory that a file named `.git` leads
/// to. `None` if there is no such file, or if it is a directory.
#[maybe_async::maybe_async]
pub async fn read_gitfile(path: &Path) -> Result<Option<PathBuf>, SetupError> {
    let bad = |reason| SetupError::GitFile {
        path: path.into(),
        reason,
    };
    let metadata = match fs::metadata(path).await {
        Err(error) if is_missing(&error) => return Ok(None),
        metadata => metadata.map_err(super::io_error(path))?,
    };
    if metadata.is_dir() {
        return Ok(None);
    }
    if !metadata.is_file() {
        return Err(super::io_error(path)(io::Error::other(
            "not a regular file",
        )));
    }
    if metadata.len() > MAX_GITFILE {
        return Err(bad("too large to be a .git file"));
    }
    let text = fs::read(path).await;
    let text = text.map_err(|_| bad(UNREADABLE))?;
    let target = text.strip_prefix(b"gitdir: ");
    let target = trim_lines(target.ok_or_else(|| bad("invalid gitfile format"))?);
    if target.is_empty() {
        return Err(bad("no path in gitfile"));
    }
    let target = path.with_file_name("").join(path_from_bytes(target));
    if !is_git_directory(&target).await {
        return Err(bad("gitfile does not point to a valid repository"));
    }
    let real = fs::canonicalize(&target).await;
    real.map(Some).map_err(super::io_error(&target))
}

/// The text without line breaks at the end.
fn trim_lines(text: &[u8]) -> &[u8] {
    let end = text.iter().rposition(|byte| !b"\r\n".contains(byte));
    &text[..end.map_or(0, |end| end + 1)]
}

/// `get_common_dir_noenv`: the git directory that has the objects, which
/// differs in a linked work tree.
#[maybe_async::maybe_async]
pub async fn common_dir(git_dir: &Path) -> io::Result<PathBuf> {
    match fs::read(&git_dir.join("commondir")).await {
        Err(error) if is_missing(&error) => Ok(git_dir.into()),
        text => {
            let dir = git_dir.join(path_from_bytes(trim_lines(&text?)));
            fs::canonicalize(&dir).await
        }
    }
}

/// `is_git_directory`: whether there are a valid `HEAD`, `objects` and
/// `refs`.
#[maybe_async::maybe_async]
pub async fn is_git_directory(dir: &Path) -> bool {
    if !has_valid_head(dir).await {
        return false;
    }
    let Ok(common) = common_dir(dir).await else {
        return false;
    };
    // The `.` can only be found by someone who may use the directory.
    fs::metadata(&common.join("objects/.")).await.is_ok()
        && fs::metadata(&common.join("refs/.")).await.is_ok()
}

/// `is_nonbare_repository_dir`: whether a directory is the work tree of a
/// repository. If its `.git` file cannot be read, it is taken for one.
#[maybe_async::maybe_async]
pub async fn is_nonbare_repository(dir: &Path) -> bool {
    let dot_git = dir.join(".git");
    match read_gitfile(&dot_git).await {
        Ok(Some(_)) => true,
        Ok(None) => is_git_directory(&dot_git).await,
        Err(SetupError::GitFile { reason, .. }) => reason == UNREADABLE,
        Err(_) => false,
    }
}

/// What `HEAD` contains.
enum Head {
    /// The name of a ref.
    Symbolic(Vec<u8>),
    /// Anything else.
    Other(Vec<u8>),
}

#[maybe_async::maybe_async]
async fn read_head(git_dir: &Path) -> io::Result<Head> {
    let path = git_dir.join("HEAD");
    if fs::symlink_metadata(&path).await?.is_symlink() {
        let target = fs::read_link(&path).await?;
        return Ok(Head::Symbolic(path_to_bytes(&target)));
    }
    let text = fs::read(&path).await?;
    let Some(name) = text.strip_prefix(b"ref:") else {
        return Ok(Head::Other(text));
    };
    let start = name.iter().position(|&byte| !is_space(byte));
    let name = &name[start.unwrap_or(name.len())..];
    let end = name.iter().rposition(|&byte| !is_space(byte));
    Ok(Head::Symbolic(name[..end.map_or(0, |end| end + 1)].into()))
}

/// `validate_headref`: whether `HEAD` is a symbolic ref or an object ID.
#[maybe_async::maybe_async]
async fn has_valid_head(git_dir: &Path) -> bool {
    match read_head(git_dir).await {
        Ok(Head::Symbolic(name)) => name.starts_with(b"refs/"),
        Ok(Head::Other(text)) => {
            let digits = text.iter().take_while(|byte| byte.is_ascii_hexdigit());
            digits.count() >= HashAlgo::Sha1.hexsz()
        }
        Err(_) => false,
    }
}

/// The branch that `HEAD` points to.
#[maybe_async::maybe_async]
pub async fn head_branch(git_dir: &Path) -> Option<Vec<u8>> {
    match read_head(git_dir).await {
        Ok(Head::Symbolic(name)) => name.strip_prefix(b"refs/heads/").map(<[u8]>::to_vec),
        _ => None,
    }
}
