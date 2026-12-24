//! Running the programs of `filter.<name>`, from `convert.c`,
//! `sub-process.c` and `run-command.c`.
//!
//! Everything here blocks. In the `async` build it runs on a thread for
//! blocking work, to its end even if the caller stops waiting, so that a
//! program is never left in the middle of a file.

use std::collections::HashMap;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use crate::config::path_from_bytes;
use crate::hash::ObjectId;
use crate::pkt_line::{
    MAX_DATA, read_contents, read_line, write_contents, write_flush, write_packet,
};

/// `struct convert_driver`: the settings of a filter. Commands are run by the
/// shell, at the top of the work tree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilterDriver {
    /// `filter.<name>.clean`: turns a file into what is stored. `%f` stands
    /// for the quoted path.
    pub clean: Option<Vec<u8>>,
    /// `filter.<name>.smudge`: the reverse.
    pub smudge: Option<Vec<u8>>,
    /// `filter.<name>.process`: a program that does both for many files. If
    /// this is set, the other two are not used.
    pub process: Option<Vec<u8>>,
    /// `filter.<name>.required`: whether files may not be stored or written
    /// without the filter.
    pub required: bool,
}

impl FilterDriver {
    /// Whether there is a command, even an empty one.
    pub(crate) fn is_configured(&self) -> bool {
        self.clean.is_some() || self.smudge.is_some() || self.process.is_some()
    }
}

/// What a filter is to do.
#[derive(Clone, Debug)]
pub(crate) enum Task {
    /// `CAP_CLEAN`: turn a file into what is stored.
    Clean,
    /// `CAP_SMUDGE`: the reverse.
    Smudge(Source),
}

/// `struct checkout_metadata`: where the contents of a file come from.
#[derive(Clone, Debug, Default)]
pub(crate) struct Source {
    /// The full name of the ref that is checked out.
    pub ref_name: Option<Vec<u8>>,
    pub commit: Option<ObjectId>,
    pub blob: Option<ObjectId>,
}

impl Task {
    fn name(&self) -> &'static [u8] {
        match self {
            Self::Clean => b"clean",
            Self::Smudge(_) => b"smudge",
        }
    }

    fn command<'a>(&self, driver: &'a FilterDriver) -> Option<&'a Vec<u8>> {
        match self {
            Self::Clean => driver.clean.as_ref(),
            Self::Smudge(_) => driver.smudge.as_ref(),
        }
    }

    /// What a program for many files is told besides the path.
    fn details(&self) -> Vec<Vec<u8>> {
        let Self::Smudge(source) = self else {
            return Vec::new();
        };
        let id = |oid: &ObjectId| oid.to_string().into_bytes();
        [
            (&b"ref="[..], source.ref_name.clone()),
            (b"treeish=", source.commit.as_ref().map(id)),
            (b"blob=", source.blob.as_ref().map(id)),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some([key, &value?, b"\n"].concat()))
        .collect()
    }
}

/// What a filter did.
pub(crate) enum Filtered {
    /// The new contents.
    Done(Vec<u8>),
    /// The old contents. The filter does not do this, or it failed for a
    /// reason.
    Unchanged(Vec<u8>, Option<String>),
}

/// Why a filter gave no contents.
enum Failure {
    /// The file can go without the filter, if that is optional.
    Filter(String),
    /// The program did not even start. Git exits.
    Start(io::Error),
}

impl From<String> for Failure {
    fn from(reason: String) -> Self {
        Self::Filter(reason)
    }
}

/// Runs filters, and owns the programs that stay for later files. They are
/// stopped when this is dropped, which waits for them.
pub(crate) struct FilterRunner(Arc<Mutex<Programs>>);

struct Programs {
    git_dir: PathBuf,
    worktree: PathBuf,
    /// `subprocess_map`, by command.
    running: HashMap<Vec<u8>, FilterProcess>,
}

impl FilterRunner {
    /// * `git_dir`: the git directory, absolute and without links.
    /// * `worktree`: the top of the work tree, likewise.
    pub fn new(git_dir: PathBuf, worktree: PathBuf) -> Self {
        Self(Arc::new(Mutex::new(Programs {
            git_dir,
            worktree,
            running: HashMap::new(),
        })))
    }

    /// `apply_filter`.
    ///
    /// * `task`: what the filter is to do.
    /// * `driver`: the filter.
    /// * `path`: the path of the file, for the program.
    /// * `data`: the contents that it gets.
    ///
    /// Fails if a program for many files ends before it answers at all.
    #[maybe_async::maybe_async]
    pub async fn apply(
        &self,
        task: Task,
        driver: &FilterDriver,
        path: &[u8],
        data: Vec<u8>,
    ) -> io::Result<Filtered> {
        let is_process = driver.process.is_some();
        let command = driver.process.as_ref().or(task.command(driver));
        let Some(command) = command.filter(|command| !command.is_empty()).cloned() else {
            return Ok(Filtered::Unchanged(data, None));
        };
        let programs = Arc::clone(&self.0);
        let path = path.to_vec();
        run_blocking(move || {
            let mut programs = programs.lock().unwrap_or_else(PoisonError::into_inner);
            let result = if is_process {
                programs.ask_process(&command, &task, &path, &data)
            } else {
                let output = programs.run_once(&command, &path, &data);
                output.map(Some).map_err(Failure::from)
            };
            match result {
                Ok(Some(new)) => Ok(Filtered::Done(new)),
                Ok(None) => Ok(Filtered::Unchanged(data, None)),
                Err(Failure::Filter(reason)) => Ok(Filtered::Unchanged(data, Some(reason))),
                Err(Failure::Start(error)) => Err(error),
            }
        })
        .await?
    }
}

#[cfg(feature = "sync")]
pub(crate) fn run_blocking<T>(work: impl FnOnce() -> T) -> io::Result<T> {
    Ok(work())
}

#[cfg(not(feature = "sync"))]
pub(crate) async fn run_blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)
}

impl Programs {
    /// `start_command` with `use_shell`, and pipes for input and output.
    fn spawn(&self, script: Vec<u8>) -> io::Result<Child> {
        let mut command = Command::new("sh");
        command.arg("-c").arg(path_from_bytes(&script));
        command.current_dir(&self.worktree);
        // The program must find the same repository. The variables of this
        // process may hold paths from another directory.
        if self.worktree.join(".git") == self.git_dir {
            command.env_remove("GIT_DIR").env_remove("GIT_WORK_TREE");
        } else {
            command.env("GIT_DIR", &self.git_dir);
            command.env("GIT_WORK_TREE", &self.worktree);
        }
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        command.spawn()
    }

    /// `apply_single_file_filter`. Fails with the reason.
    fn run_once(&self, command: &[u8], path: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
        let shown = String::from_utf8_lossy(command);
        let child = self.spawn(expand(command, path));
        let mut child =
            child.map_err(|error| format!("cannot run external filter '{shown}': {error}"))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let mut output = Vec::new();
        // Both at once, or the pipes could fill up.
        let (written, read) = thread::scope(|scope| {
            let writer = scope.spawn(|| stdin.map_or(Ok(()), |mut stdin| stdin.write_all(data)));
            let read = stdout.map_or(Ok(0), |mut stdout| stdout.read_to_end(&mut output));
            let written = writer.join();
            (
                written.unwrap_or_else(|_| Err(io::ErrorKind::Other.into())),
                read,
            )
        });
        let status = child.wait();
        // A program need not read everything.
        let written = written.or_else(|error| match error.kind() {
            io::ErrorKind::BrokenPipe => Ok(()),
            _ => Err(error),
        });
        let status = written.and(read).and(status);
        let status = status.map_err(|error| format!("external filter '{shown}': {error}"))?;
        if status.success() {
            Ok(output)
        } else {
            let status = describe(status);
            Err(format!("external filter '{shown}' failed with {status}"))
        }
    }

    /// `apply_multi_file_filter`. `None` if the program does not do this task.
    fn ask_process(
        &mut self,
        command: &[u8],
        task: &Task,
        path: &[u8],
        data: &[u8],
    ) -> Result<Option<Vec<u8>>, Failure> {
        let shown = String::from_utf8_lossy(command);
        if path.len() > MAX_DATA - b"pathname=\n".len() {
            let reason = "path name too long for external filter";
            return Err(Failure::Filter(reason.into()));
        }
        if !self.running.contains_key(command) {
            let process = self.spawn(command.to_vec()).and_then(FilterProcess::start);
            let process = process.map_err(|error| {
                let reason = format!("cannot start external filter '{shown}': {error}");
                match error.kind() {
                    // It is there, but is no filter.
                    io::ErrorKind::InvalidData => Failure::Filter(reason),
                    kind => Failure::Start(io::Error::new(kind, reason)),
                }
            })?;
            self.running.insert(command.to_vec(), process);
        }
        let process = self
            .running
            .get_mut(command)
            .filter(|process| process.tasks.contains(&task.name()));
        let Some(process) = process else {
            return Ok(None);
        };
        if process.aborted {
            return Err(format!("external filter '{shown}' takes no more files").into());
        }
        // `handle_filter_error`
        match process.ask(task, path, data) {
            Ok(Answer::Contents(data)) => Ok(Some(data)),
            Ok(Answer::Status(status)) if status == b"error" => {
                Err(format!("external filter '{shown}' reported an error").into())
            }
            Ok(Answer::Status(status)) if status == b"abort" => {
                process.aborted = true;
                Err(format!("external filter '{shown}' takes no more files").into())
            }
            Ok(Answer::Status(status)) => {
                self.stop(command);
                let status = status.escape_ascii();
                Err(format!("external filter '{shown}' answered '{status}'").into())
            }
            Err(error) => {
                self.stop(command);
                Err(format!("external filter '{shown}' failed: {error}").into())
            }
        }
    }

    /// `subprocess_stop`: stop a program that broke the protocol. The next
    /// file starts it again.
    fn stop(&mut self, command: &[u8]) {
        if let Some(mut process) = self.running.remove(command) {
            process.kill();
        }
    }
}

/// `struct cmd2process`: a program that is running.
struct FilterProcess {
    child: Child,
    /// Both are there until the end.
    pipes: Option<(BufWriter<ChildStdin>, BufReader<ChildStdout>)>,
    /// The names of the tasks that it can do.
    tasks: Vec<&'static [u8]>,
    /// Whether it said that it takes no more files.
    aborted: bool,
}

/// What a program says about a file.
enum Answer {
    Contents(Vec<u8>),
    /// Any status but `success`.
    Status(Vec<u8>),
}

impl FilterProcess {
    /// `start_multi_file_filter_fn`: greet a new program.
    fn start(mut child: Child) -> io::Result<Self> {
        let pipes = child.stdin.take().zip(child.stdout.take());
        let mut process = Self {
            child,
            pipes: pipes.map(|(stdin, stdout)| (BufWriter::new(stdin), BufReader::new(stdout))),
            tasks: Vec::new(),
            aborted: false,
        };
        let greeted = process.handshake();
        if greeted.is_err() {
            process.kill();
        }
        greeted.map(|()| process)
    }

    fn pipes(&mut self) -> io::Result<&mut (BufWriter<ChildStdin>, BufReader<ChildStdout>)> {
        let pipes = self.pipes.as_mut();
        pipes.ok_or_else(|| io::ErrorKind::BrokenPipe.into())
    }

    /// `subprocess_handshake`
    fn handshake(&mut self) -> io::Result<()> {
        let (stdin, stdout) = self.pipes()?;
        write_packet(stdin, b"git-filter-client\n")?;
        write_packet(stdin, b"version=2\n")?;
        write_flush(stdin)?;
        for expected in [Some(&b"git-filter-server"[..]), Some(b"version=2"), None] {
            let line = read_line(stdout)?;
            if line.as_deref() != expected {
                let name = |line: Option<&[u8]>| {
                    line.map_or("flush packet".into(), |line| {
                        format!("'{}'", line.escape_ascii())
                    })
                };
                let (line, expected) = (name(line.as_deref()), name(expected));
                return Err(protocol_error(format!("got {line}, expected {expected}")));
            }
        }
        // `delay` is not used, but programs may insist on it.
        let known = [
            &b"capability=clean"[..],
            b"capability=smudge",
            b"capability=delay",
        ];
        for capability in known {
            write_packet(stdin, &[capability, b"\n"].concat())?;
        }
        write_flush(stdin)?;
        let mut tasks = Vec::new();
        while let Some(line) = read_line(stdout)? {
            if line.starts_with(b"capability=") && !known.contains(&&line[..]) {
                let line = line.escape_ascii();
                return Err(protocol_error(format!("unsupported '{line}'")));
            }
            let capability = line.strip_prefix(b"capability=");
            let names = [&b"clean"[..], b"smudge"].into_iter();
            tasks.extend(names.filter(|&name| capability == Some(name)));
        }
        self.tasks = tasks;
        Ok(())
    }

    fn ask(&mut self, task: &Task, path: &[u8], data: &[u8]) -> io::Result<Answer> {
        let (stdin, stdout) = self.pipes()?;
        write_packet(stdin, &[b"command=", task.name(), b"\n"].concat())?;
        write_packet(stdin, &[b"pathname=", path, b"\n"].concat())?;
        for detail in task.details() {
            write_packet(stdin, &detail)?;
        }
        write_flush(stdin)?;
        write_contents(stdin, data)?;
        write_flush(stdin)?;
        let status = read_status(stdout, Vec::new())?;
        if status != b"success" {
            return Ok(Answer::Status(status));
        }
        let data = read_contents(stdout)?;
        // The second status may be left out, if the first still holds.
        let status = read_status(stdout, status)?;
        Ok(if status == b"success" {
            Answer::Contents(data)
        } else {
            Answer::Status(status)
        })
    }

    fn kill(&mut self) {
        // It may have ended by itself.
        let _ = self.child.kill();
    }
}

impl Drop for FilterProcess {
    /// `subprocess_exit_handler`: the end of its input tells the program to
    /// finish.
    fn drop(&mut self) {
        self.pipes = None;
        let _ = self.child.wait();
    }
}

/// `subprocess_read_status`: the last status in a list, or the old one.
fn read_status(input: &mut impl Read, old: Vec<u8>) -> io::Result<Vec<u8>> {
    let mut status = old;
    while let Some(line) = read_line(input)? {
        if let Some(value) = line.strip_prefix(b"status=") {
            status = value.to_vec();
        }
    }
    Ok(status)
}

fn protocol_error(reason: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

/// Replace `%f` by the quoted path, and `%%` by `%`.
fn expand(command: &[u8], path: &[u8]) -> Vec<u8> {
    let mut script = Vec::with_capacity(command.len() + path.len());
    let mut rest = command;
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        match (byte, tail.first()) {
            (b'%', Some(b'%')) => script.push(b'%'),
            (b'%', Some(b'f')) => script.extend(quote(path)),
            _ => {
                script.push(byte);
                continue;
            }
        }
        rest = &tail[1..];
    }
    script
}

/// `sq_quote_buf`: quote a word for the shell.
fn quote(word: &[u8]) -> Vec<u8> {
    let quoted = word.iter().flat_map(|&byte| match byte {
        b'\'' | b'!' => vec![b'\'', b'\\', byte, b'\''],
        _ => vec![byte],
    });
    b"'".iter().copied().chain(quoted).chain(*b"'").collect()
}

fn describe(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("status {code}"),
        None => status.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_expanded() {
        for (command, expected) in [
            ("cat", "cat"),
            ("a %f %f", "a 'x y' 'x y'"),
            ("%%f %d %", "%f %d %"),
            ("%%%f", "%'x y'"),
        ] {
            assert_eq!(expand(command.as_bytes(), b"x y"), expected.as_bytes());
        }
        assert_eq!(quote(b"it's!"), br"'it'\''s'\!''");
    }
}
