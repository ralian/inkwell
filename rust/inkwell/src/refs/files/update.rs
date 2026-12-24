//! Changing refs: `files_transaction_prepare` and
//! `files_transaction_finish`.
//!
//! [`Transaction::prepare`] locks and checks everything and writes the new
//! values into the lock files. Only [`Transaction::finish`] changes refs.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use super::{FileRefStore, LogRefs, RACE_ATTEMPTS, Raw, is_absent};
use crate::hash::{HashAlgo, ObjectId};
use crate::hook::{HookInput, HookRun};
use crate::lockfile::{LockFile, LockOptions};
use crate::refs::name::parents;
use crate::refs::packed::Packed;
use crate::refs::{
    Change, Expected, RefError, RefLog, RefUpdate, RefValue, check_store_name, is_pseudo_ref,
    is_root_ref_syntax, refname_is_safe, resolve_ref,
};
use crate::tempfile::{TempFile, adjust_shared_perm, fs};

const HEAD: &[u8] = b"HEAD";

/// Make `updates`, or fail without changing anything if one is refused.
#[maybe_async::maybe_async]
pub async fn run(store: &FileRefStore, updates: &[RefUpdate]) -> Result<(), RefError> {
    let mut transaction = Transaction::new(store, updates)?;
    // `ref_transaction_prepare`
    let mut result = transaction.ask_hook("preparing").await;
    if result.is_ok() {
        result = transaction.prepare().await;
        if result.is_ok() {
            result = transaction.ask_hook("prepared").await;
        }
    }
    let is_refused = matches!(result, Err(RefError::Hook { .. }));
    if result.is_ok() {
        result = transaction.finish().await;
    }
    let lines = transaction.hook_input();
    transaction.release().await;
    // Nobody asks whether these fail.
    if is_refused {
        run_hook(store, "aborted", lines).await;
    } else if result.is_ok() {
        run_hook(store, "committed", lines).await;
    }
    result
}

/// `run_transaction_hook`.
///
/// * `phase`: what is going on.
/// * `lines`: the updates.
#[maybe_async::maybe_async]
async fn run_hook(store: &FileRefStore, phase: &str, lines: Vec<u8>) -> HookRun {
    match &store.hooks {
        Some(hooks) if !lines.is_empty() => {
            let input = HookInput {
                stdin: lines,
                ..HookInput::new([phase])
            };
            hooks.run("reference-transaction", input).await
        }
        _ => HookRun::default(),
    }
}

/// `struct ref_update` with its `struct ref_lock`.
struct Pending {
    update: RefUpdate,
    /// The update that led to this one through a symbolic ref.
    parent: Option<usize>,
    /// `REF_LOG_ONLY`: only write the reflog of a symbolic ref.
    log_only: bool,
    /// `REF_UPDATE_VIA_HEAD`: `HEAD` led here, and is logged already.
    via_head: bool,
    /// `REF_LOG_VIA_SPLIT`: the update of `HEAD` because its branch, the
    /// `parent`, is updated.
    follows_branch: bool,
    lock: Option<LockFile>,
    /// The value before the update.
    old: Option<ObjectId>,
    /// There is a file to delete, not only a line in `packed-refs`.
    loose: bool,
    /// `REF_NEEDS_COMMIT`: the lock file has a new value.
    written: bool,
}

struct Transaction<'a> {
    store: &'a FileRefStore,
    pending: Vec<Pending>,
    /// The refs that are changed, not only logged.
    names: BTreeSet<Vec<u8>>,
    packed_lock: Option<LockFile>,
    new_packed: Option<TempFile>,
}

impl Pending {
    fn new(update: RefUpdate) -> Self {
        Self {
            update,
            parent: None,
            log_only: false,
            via_head: false,
            follows_branch: false,
            lock: None,
            old: None,
            loose: false,
            written: false,
        }
    }

    fn name(&self) -> &[u8] {
        &self.update.name
    }

    fn deletes(&self) -> bool {
        self.update.change == Change::Delete && !self.log_only
    }

    /// `check_old_oid` and `ref_update_check_old_target`.
    ///
    /// * `name`: the ref to name in errors.
    /// * `target`: where the ref points if it is symbolic.
    fn check(&self, name: Vec<u8>, target: Option<&[u8]>) -> Result<(), RefError> {
        let symbolic = |target: &[u8]| RefValue::Symbolic(target.to_vec());
        let actual = match (&self.update.expected, self.old, target) {
            (Expected::Any, ..) | (Expected::Missing, None, None) => return Ok(()),
            (Expected::Missing, ..) => return Err(RefError::Exists { name }),
            (Expected::Value(RefValue::Symbolic(_)), _, Some(target)) => symbolic(target),
            (_, Some(old), _) => RefValue::Id(old),
            (_, None, _) => return Err(RefError::Missing { name }),
        };
        match &self.update.expected {
            Expected::Value(expected) if *expected != actual => Err(RefError::Changed {
                name,
                actual,
                expected: expected.clone(),
            }),
            _ => Ok(()),
        }
    }
}

impl<'a> Transaction<'a> {
    fn new(store: &'a FileRefStore, updates: &[RefUpdate]) -> Result<Self, RefError> {
        let mut names = BTreeSet::new();
        for update in updates {
            check_update(update, store.algo)?;
            if !names.insert(update.name.clone()) {
                let name = update.name.clone();
                return Err(RefError::Duplicate { name });
            }
        }
        Ok(Self {
            store,
            pending: updates.iter().cloned().map(Pending::new).collect(),
            names,
            packed_lock: None,
            new_packed: None,
        })
    }

    /// Let the hook refuse the updates.
    #[maybe_async::maybe_async]
    async fn ask_hook(&self, phase: &'static str) -> Result<(), RefError> {
        let run = run_hook(self.store, phase, self.hook_input()).await;
        if run.failed {
            let problems = run.problems;
            return Err(RefError::Hook { phase, problems });
        }
        Ok(())
    }

    /// `transaction_hook_feed_stdin`: a line for each ref that is changed: the
    /// expected and the new value, and the name.
    fn hook_input(&self) -> Vec<u8> {
        let null = self.store.algo.null_oid();
        let text = |value: Option<&RefValue>| match value {
            Some(RefValue::Id(oid)) => oid.to_string().into_bytes(),
            Some(RefValue::Symbolic(target)) => [b"ref:", &target[..]].concat(),
            None => null.to_string().into_bytes(),
        };
        let changed = self.pending.iter().filter(|pending| !pending.log_only);
        let lines = changed.flat_map(|pending| {
            let old = match &pending.update.expected {
                Expected::Value(value) => Some(value),
                Expected::Any | Expected::Missing => None,
            };
            let new = match &pending.update.change {
                Change::Set(value) => Some(value),
                Change::Verify | Change::Delete => None,
            };
            [
                &text(old)[..],
                b" ",
                &text(new),
                b" ",
                pending.name(),
                b"\n",
            ]
            .concat()
        });
        lines.collect()
    }

    /// `files_transaction_prepare`.
    #[maybe_async::maybe_async]
    async fn prepare(&mut self) -> Result<(), RefError> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let branch = match self.store.read_raw(HEAD).await {
            Ok(Raw::Found {
                value: RefValue::Symbolic(target),
                ..
            }) => Some(target),
            Ok(_) | Err(RefError::Broken { .. }) => None,
            Err(e) => return Err(e),
        };
        let mut created = Vec::new();
        let mut index = 0;
        // Symbolic refs add more updates on the way.
        while index < self.pending.len() {
            if self.lock(index, branch.as_deref()).await? {
                created.push(index);
            }
            index += 1;
        }
        let packed = self.store.packed().await?;
        for &index in &created {
            self.check_conflicts(index, &packed)?;
        }
        self.prepare_packed().await
    }

    /// `lock_ref_for_update`. Returns whether the ref does not exist yet.
    ///
    /// * `branch`: the ref that `HEAD` points to.
    #[maybe_async::maybe_async]
    async fn lock(&mut self, index: usize, branch: Option<&[u8]>) -> Result<bool, RefError> {
        self.follow_with_head(index, branch)?;
        let raw = self.lock_raw(index).await?;
        let (target, created) = match raw {
            Raw::Found {
                value: RefValue::Symbolic(target),
                ..
            } => (Some(target), false),
            Raw::Found {
                value: RefValue::Id(oid),
                ..
            } => {
                self.pending[index].old = Some(oid);
                (None, false)
            }
            Raw::Missing { .. } => (None, true),
        };

        if self.pending[index].follows_branch {
            self.check_head(index, target.as_deref())?;
        } else if let Some(target) = &target {
            if self.pending[index].update.follow {
                self.split(index, target)?;
            } else {
                let old = resolve_ref(self.store, target).await;
                match old {
                    Ok(resolved) => self.pending[index].old = resolved.oid,
                    // Without expectations a damaged ref can be replaced.
                    Err(_) if self.pending[index].update.expected == Expected::Any => {}
                    Err(e) => return Err(e),
                }
                self.pending[index].check(self.origin(index), Some(target))?;
            }
        } else {
            let pending = &self.pending[index];
            pending.check(self.origin(index), None)?;
            let old = pending.old;
            for ancestor in self.ancestors(index) {
                self.pending[ancestor].old = old;
            }
        }
        self.write(index, target.is_some()).await?;
        Ok(created)
    }

    /// `split_head_update`: if the update is of the branch that `HEAD`
    /// points to, log it for `HEAD` too.
    fn follow_with_head(&mut self, index: usize, branch: Option<&[u8]>) -> Result<(), RefError> {
        let pending = &self.pending[index];
        if pending.log_only
            || pending.via_head
            || pending.update.log.is_none()
            || pending.update.change == Change::Verify
            || Some(pending.name()) != branch
        {
            return Ok(());
        }
        if self.names.contains(HEAD) {
            return Err(RefError::Duplicate { name: HEAD.into() });
        }
        let update = RefUpdate {
            name: HEAD.into(),
            expected: Expected::Any,
            follow: false,
            ..pending.update.clone()
        };
        self.pending.push(Pending {
            parent: Some(index),
            log_only: true,
            follows_branch: true,
            ..Pending::new(update)
        });
        Ok(())
    }

    /// Whether `HEAD`, now that it is locked, still points to the branch.
    fn check_head(&self, index: usize, target: Option<&[u8]>) -> Result<(), RefError> {
        let branch = self.pending[index].parent.map(|p| self.pending[p].name());
        if target == branch {
            return Ok(());
        }
        let actual = match (target, self.pending[index].old) {
            (Some(target), _) => RefValue::Symbolic(target.to_vec()),
            (None, Some(oid)) => RefValue::Id(oid),
            (None, None) => return Err(RefError::Missing { name: HEAD.into() }),
        };
        Err(RefError::Changed {
            name: HEAD.into(),
            actual,
            expected: RefValue::Symbolic(branch.unwrap_or_default().to_vec()),
        })
    }

    /// `split_symref_update`: update the ref that a symbolic ref points to,
    /// and only log the update for the symbolic ref itself.
    fn split(&mut self, index: usize, target: &[u8]) -> Result<(), RefError> {
        if check_store_name(target).is_none() || is_pseudo_ref(target) {
            return Err(RefError::Broken {
                name: self.pending[index].name().to_vec(),
                reason: "it points to an invalid name",
            });
        }
        if !self.names.insert(target.to_vec()) {
            let name = target.to_vec();
            return Err(RefError::Duplicate { name });
        }
        let pending = &mut self.pending[index];
        let update = RefUpdate {
            name: target.to_vec(),
            ..pending.update.clone()
        };
        let via_head = pending.via_head || pending.name() == HEAD;
        pending.log_only = true;
        self.pending.push(Pending {
            parent: Some(index),
            via_head,
            ..Pending::new(update)
        });
        Ok(())
    }

    /// `lock_raw_ref`: lock the ref, then read it.
    #[maybe_async::maybe_async]
    async fn lock_raw(&mut self, index: usize) -> Result<Raw, RefError> {
        let store = self.store;
        let pending = &self.pending[index];
        let name = pending.name().to_vec();
        let must_exist = !pending.log_only && matches!(pending.update.expected, Expected::Value(_));
        let missing = || RefError::Missing {
            name: self.origin(index),
        };
        let path = store.ref_path(&name);
        let options = LockOptions {
            no_deref: true,
            retry: store.options.ref_lock_retry,
            shared: store.options.shared,
            ..LockOptions::default()
        };
        let mut attempts = RACE_ATTEMPTS;
        let lock = loop {
            attempts -= 1;
            match create_parents(&store.git_dir, &path).await {
                Err(e) if e.kind() == io::ErrorKind::NotFound && attempts > 0 => continue,
                Err(e) if e.kind() == io::ErrorKind::NotADirectory => {
                    if must_exist {
                        return Err(missing());
                    }
                    return Err(self.blocked(index, e).await);
                }
                Err(error) => return Err(RefError::Io { path, error }),
                Ok(()) => {}
            }
            match LockFile::hold(&path, &options).await {
                Ok(lock) => break lock,
                // Another process removed the empty directory.
                Err(e) if e.io_error().kind() == io::ErrorKind::NotFound && attempts > 0 => {}
                Err(error) => {
                    let name = self.origin(index);
                    return Err(RefError::Locked { name, error });
                }
            }
        };
        let raw = store.read_raw(&name).await;
        if let Ok(Raw::Missing { directory }) = raw {
            if must_exist {
                return Err(missing());
            }
            if directory && let Err(e) = remove_empty_directories(&path).await {
                return Err(self.blocked(index, e).await);
            }
        }
        let pending = &mut self.pending[index];
        pending.loose = matches!(raw, Ok(Raw::Found { packed: false, .. }));
        pending.lock = Some(lock);
        raw
    }

    /// The error for a ref that cannot be created because of what is on
    /// disk: the ref in its way, or `error` if that is something else.
    #[maybe_async::maybe_async]
    async fn blocked(&self, index: usize, error: io::Error) -> RefError {
        use crate::refs::RefStore;

        let name = self.pending[index].name();
        for parent in parents(name) {
            if let Ok(Raw::Found { .. }) = self.store.read_raw(parent).await {
                return RefError::Conflict {
                    name: self.origin(index),
                    other: parent.to_vec(),
                };
            }
        }
        let below = self.store.list_refs(&[name, b"/"].concat()).await;
        match below.ok().and_then(|list| list.refs.into_iter().next()) {
            Some(found) => RefError::Conflict {
                name: self.origin(index),
                other: found.name,
            },
            None => RefError::Io {
                path: self.store.ref_path(name),
                error,
            },
        }
    }

    /// Write the new value to the lock file, if there is one, and close it.
    ///
    /// * `symbolic`: whether the ref is symbolic now.
    #[maybe_async::maybe_async]
    async fn write(&mut self, index: usize, symbolic: bool) -> Result<(), RefError> {
        let pending = &mut self.pending[index];
        let text = match &pending.update.change {
            _ if pending.log_only => None,
            Change::Set(RefValue::Symbolic(target)) => {
                Some([b"ref: ", &target[..], b"\n"].concat())
            }
            Change::Set(RefValue::Id(new)) if symbolic || pending.old != Some(*new) => {
                Some(format!("{new}\n").into_bytes())
            }
            _ => None,
        };
        let Some(lock) = &mut pending.lock else {
            return Ok(());
        };
        let result = match (&text, lock.file()) {
            (Some(text), Some(file)) => fs::write_all(file, text).await,
            _ => Ok(()),
        };
        let result = match result {
            Ok(()) => lock.close().await,
            Err(e) => Err(e),
        };
        pending.written = text.is_some();
        result.map_err(|error| RefError::Io {
            path: lock.path().to_owned(),
            error,
        })
    }

    /// `refs_verify_refnames_available`: whether a new ref conflicts with a
    /// packed one or with one in this transaction. Loose refs were in the
    /// way of the lock file already.
    fn check_conflicts(&self, index: usize, packed: &Packed) -> Result<(), RefError> {
        let name = self.pending[index].name();
        let above = parents(name)
            .find(|parent| packed.find(parent).is_some() || self.names.contains(*parent));
        let below = [name, b"/"].concat();
        let below_packed = || packed.with_prefix(&below).next().map(|r| packed.name(r));
        let below_new = || {
            let next = self.names.range(below.clone()..).next();
            next.filter(|name| name.starts_with(&below))
                .map(Vec::as_slice)
        };
        match above.or_else(below_packed).or_else(below_new) {
            None => Ok(()),
            Some(other) => Err(RefError::Conflict {
                name: self.origin(index),
                other: other.to_vec(),
            }),
        }
    }

    /// Lock `packed-refs` if refs are deleted, so that nobody packs them
    /// meanwhile, and write the new file next to it if it lists them.
    #[maybe_async::maybe_async]
    async fn prepare_packed(&mut self) -> Result<(), RefError> {
        let store = self.store;
        let deleted = self.pending.iter().filter(|pending| pending.deletes());
        let deleted = deleted.map(Pending::name);
        let deleted: BTreeSet<_> = deleted.filter(|name| !is_root_ref_syntax(name)).collect();
        let Some(first) = deleted.first() else {
            return Ok(());
        };
        let path = store.packed_path();
        let options = LockOptions {
            retry: store.options.packed_lock_retry,
            shared: store.options.shared,
            ..LockOptions::default()
        };
        let mut lock = match LockFile::hold(&path, &options).await {
            Ok(lock) => lock,
            Err(error) => {
                let name = first.to_vec();
                return Err(RefError::Locked { name, error });
            }
        };
        let failed = |path: &Path, error| RefError::Io {
            path: path.to_owned(),
            error,
        };
        let closed = lock.close().await;
        closed.map_err(|e| failed(lock.path(), e))?;
        // The file may have been replaced by one that looks the same.
        let packed = Packed::read(&path, store.algo).await;
        let packed = store.keep_packed(packed.map_err(|e| failed(&path, e))?);
        if deleted.iter().any(|name| packed.find(name).is_some()) {
            let contents = packed.without(|name| deleted.contains(name));
            let mut new_path = lock.locked_path().as_os_str().to_owned();
            new_path.push(".new");
            let new_path = PathBuf::from(new_path);
            let written = write_new(&new_path, &contents, &options).await;
            self.new_packed = Some(written.map_err(|e| failed(&new_path, e))?);
        }
        self.packed_lock = Some(lock);
        Ok(())
    }

    /// `files_transaction_finish`. Updates come before deletions, so that
    /// all objects that are still wanted stay referenced.
    #[maybe_async::maybe_async]
    async fn finish(&mut self) -> Result<(), RefError> {
        for index in 0..self.pending.len() {
            let pending = &self.pending[index];
            if pending.written || pending.log_only {
                self.write_log(index).await?;
            }
            if self.pending[index].written
                && let Some(lock) = self.pending[index].lock.take()
            {
                let path = lock.locked_path().to_owned();
                let directory = fs::symlink_metadata(&path).await;
                if directory.is_ok_and(|metadata| metadata.is_dir()) {
                    // If it is not empty, renaming fails and says so.
                    let _ = remove_empty_directories(&path).await;
                }
                let committed = lock.commit().await;
                committed.map_err(|error| RefError::Io { path, error })?;
            }
        }

        let store = self.store;
        for pending in self.pending.iter().filter(|pending| pending.deletes()) {
            // A reflog that is left over does no harm, so git goes on too.
            let _ = fs::remove_file(&store.log_path(pending.name())).await;
            remove_empty_parents(&store.git_dir.join("logs"), pending.name()).await;
        }
        if let (Some(new), Some(lock)) = (self.new_packed.take(), &self.packed_lock) {
            let path = lock.locked_path().to_owned();
            let renamed = new.rename(&path).await;
            renamed.map_err(|error| RefError::Io { path, error })?;
        }
        let deleted = self.pending.iter().filter(|p| p.deletes() && p.loose);
        for pending in deleted {
            let path = store.ref_path(pending.name());
            match fs::remove_file(&path).await {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    return Err(RefError::Io { path, error: e });
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// `parse_and_write_reflog`.
    #[maybe_async::maybe_async]
    async fn write_log(&self, index: usize) -> Result<(), RefError> {
        let pending = &self.pending[index];
        let Some(log) = &pending.update.log else {
            return Ok(());
        };
        let null = self.store.algo.null_oid();
        let new = match &pending.update.change {
            Change::Verify => return Ok(()),
            Change::Delete => null,
            Change::Set(RefValue::Id(new)) => *new,
            // A ref that points nowhere yet is not logged.
            Change::Set(RefValue::Symbolic(target)) => {
                match resolve_ref(self.store, target).await {
                    Ok(resolved) if resolved.oid.is_some() => resolved.oid.unwrap_or(null),
                    _ => return Ok(()),
                }
            }
        };
        let source = match pending.parent {
            Some(parent) if pending.follows_branch => &self.pending[parent],
            _ => pending,
        };
        let line = log.line(&source.old.unwrap_or(null), &new);
        let path = self.store.log_path(pending.name());
        let written = self.append(&path, pending.name(), log, &line).await;
        written.map_err(|error| RefError::Io { path, error })
    }

    /// `log_ref_setup` and `log_ref_write_fd`: append to a reflog. One that
    /// does not exist is only created for some refs.
    #[maybe_async::maybe_async]
    async fn append(&self, path: &Path, name: &[u8], log: &RefLog, line: &[u8]) -> io::Result<()> {
        let options = &self.store.options;
        let create = log.create || is_logged(options.log_refs, name);
        let mut attempts = RACE_ATTEMPTS;
        let mut file = loop {
            attempts -= 1;
            match fs::open_append(path, create).await {
                Ok(file) => break file,
                Err(e) if !create => {
                    let none = e.kind() == io::ErrorKind::IsADirectory || is_absent(&e);
                    return if none { Ok(()) } else { Err(e) };
                }
                Err(e) if attempts == 0 => return Err(e),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    match create_parents(&self.store.git_dir, path).await {
                        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                        _ => {}
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::IsADirectory => {
                    remove_empty_directories(path).await?;
                }
                Err(e) => return Err(e),
            }
        };
        adjust_shared_perm(path, options.shared).await?;
        fs::write_all(&mut file, line).await?;
        fs::close(file).await
    }

    /// `files_transaction_cleanup`: give up the locks that are left, and
    /// remove directories that were only needed for them or for refs that
    /// are gone.
    #[maybe_async::maybe_async]
    async fn release(self) {
        let Self {
            store,
            pending,
            packed_lock,
            new_packed,
            ..
        } = self;
        if let Some(new) = new_packed {
            let _ = new.delete().await;
        }
        for pending in pending {
            if let Some(lock) = pending.lock {
                let _ = lock.rollback().await;
            }
            remove_empty_parents(&store.git_dir, &pending.update.name).await;
        }
        if let Some(lock) = packed_lock {
            let _ = lock.rollback().await;
        }
    }

    /// The updates that led to this one, nearest first.
    fn ancestors(&self, index: usize) -> Vec<usize> {
        std::iter::successors(self.pending[index].parent, |&p| self.pending[p].parent).collect()
    }

    /// `ref_update_original_update_refname`: the ref that the caller named.
    fn origin(&self, index: usize) -> Vec<u8> {
        let first = self.ancestors(index).last().copied().unwrap_or(index);
        self.pending[first].name().to_vec()
    }
}

/// `ref_transaction_update`: refuse what cannot be right.
fn check_update(update: &RefUpdate, algo: HashAlgo) -> Result<(), RefError> {
    let name = &update.name;
    let refuse = |reason| {
        Err(RefError::InvalidUpdate {
            name: name.clone(),
            reason,
        })
    };
    let valid = match update.change {
        Change::Delete => refname_is_safe(name).or_else(|| check_store_name(name)),
        _ => check_store_name(name),
    };
    if valid.is_none() {
        return Err(RefError::InvalidName { name: name.clone() });
    }
    if is_pseudo_ref(name) {
        return refuse("it is not a ref that can be updated");
    }
    let new = match &update.change {
        Change::Set(value) => Some(value),
        _ => None,
    };
    let old = match &update.expected {
        Expected::Value(value) => Some(value),
        _ => None,
    };
    for value in [new, old].into_iter().flatten() {
        match value {
            RefValue::Id(oid) if oid.is_null() => {
                return refuse("the null object ID is not a value");
            }
            RefValue::Id(oid) if oid.hash_algo() != Some(algo) => {
                return refuse("the object ID is of another hash algorithm");
            }
            _ => {}
        }
    }
    if let Some(RefValue::Symbolic(target)) = new {
        if check_store_name(target).is_none() {
            let name = target.clone();
            return Err(RefError::InvalidName { name });
        }
        if name == HEAD && !target.starts_with(super::REFS) {
            return refuse("HEAD can only point below refs/");
        }
    }
    match &update.log {
        Some(log) if log.check_committer().is_none() => {
            refuse("the committer must look like 'Name <email> 1700000000 +0000'")
        }
        _ => Ok(()),
    }
}

/// `should_autocreate_reflog`.
fn is_logged(log_refs: LogRefs, name: &[u8]) -> bool {
    const LOGGED: [&[u8]; 3] = [b"refs/heads/", b"refs/remotes/", b"refs/notes/"];
    match log_refs {
        LogRefs::None => false,
        LogRefs::Normal => name == HEAD || LOGGED.iter().any(|prefix| name.starts_with(prefix)),
        LogRefs::Always => true,
    }
}

/// Create a file with `contents` and close it.
#[maybe_async::maybe_async]
async fn write_new(path: &Path, contents: &[u8], options: &LockOptions) -> io::Result<TempFile> {
    let mut new = TempFile::create(path, options.mode, options.shared).await?;
    if let Some(file) = new.file() {
        fs::write_all(file, contents).await?;
    }
    new.close().await?;
    Ok(new)
}

/// `safe_create_leading_directories`: create the directories between `top`,
/// which exists, and `path`.
///
/// `NotADirectory` if there is a file in the way, and `NotFound` if another
/// process removes a directory at the same time.
#[maybe_async::maybe_async]
async fn create_parents(top: &Path, path: &Path) -> io::Result<()> {
    let below = path.ancestors().skip(1).take_while(|dir| *dir != top);
    let mut missing: Vec<_> = below.collect();
    while let Some(dir) = missing.pop() {
        match fs::create_dir(dir).await {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if !fs::metadata(dir).await?.is_dir() {
                    return Err(io::ErrorKind::NotADirectory.into());
                }
            }
            result => result?,
        }
    }
    Ok(())
}

/// `remove_empty_directories`: remove a directory that contains nothing but
/// empty directories.
#[maybe_async::maybe_async]
async fn remove_empty_directories(path: &Path) -> io::Result<()> {
    let mut dirs = vec![path.to_owned()];
    let mut next = 0;
    while let Some(dir) = dirs.get(next).cloned() {
        for name in fs::file_names(&dir).await? {
            let entry = dir.join(name);
            if !fs::symlink_metadata(&entry).await?.is_dir() {
                return Err(io::ErrorKind::DirectoryNotEmpty.into());
            }
            dirs.push(entry);
        }
        next += 1;
    }
    for dir in dirs.iter().rev() {
        fs::remove_dir(dir).await?;
    }
    Ok(())
}

/// `try_remove_empty_parents`: remove the directories above the ref `name`
/// that are empty, but not `refs/heads` and the like.
#[maybe_async::maybe_async]
async fn remove_empty_parents(top: &Path, name: &[u8]) {
    for parent in parents(name).skip(2).collect::<Vec<_>>().into_iter().rev() {
        let path = crate::read_cache::worktree_path(top, parent);
        if fs::remove_dir(&path).await.is_err() {
            return;
        }
    }
}
