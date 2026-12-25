//! Running `ink` in a terminal.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitStatus};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// How long the program may take before the test fails.
const LIMIT: Duration = Duration::from_secs(20);
/// How long it prints nothing when it waits for a key.
const QUIET: Duration = Duration::from_millis(150);

/// What a program did in a terminal.
#[derive(Debug)]
pub struct Session {
    pub status: ExitStatus,
    pub output: String,
    /// Whether the terminal's settings are as before.
    pub is_restored: bool,
}

impl Session {
    /// Whether the cursor can be seen at the end.
    pub fn shows_cursor(&self) -> bool {
        self.output.rfind("\x1b[?25h") >= self.output.rfind("\x1b[?25l")
    }
}

/// Run a program in a terminal of its own.
///
/// * `prompt`: what it prints before it waits for the first key.
/// * `keys`: what to type. Each waits until the program is quiet.
pub fn run(mut command: Command, prompt: &str, keys: &[&[u8]]) -> Session {
    let (terminal, program_side) = open();
    let before = settings(&terminal);
    command
        .env("TERM", "xterm")
        .stdin(program_side.try_clone().unwrap())
        .stdout(program_side.try_clone().unwrap())
        .stderr(program_side.try_clone().unwrap());
    // SAFETY: these functions may be called between fork and exec.
    unsafe {
        command.pre_exec(|| {
            // The tests may run where it is ignored, such as in the background.
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            libc::setsid();
            libc::ioctl(0, libc::TIOCSCTTY, 0);
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();
    let mut keyboard = File::from(terminal.try_clone().unwrap());
    let mut screen = Screen::new(terminal);

    let start = Instant::now();
    screen.read_until(|text| text.contains(prompt), start);
    for key in keys {
        screen.read_until_quiet();
        keyboard.write_all(key).unwrap();
    }
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > LIMIT {
            let _ = child.kill();
            panic!("still running: {:?}", screen.text());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    screen.read_until_quiet();
    Session {
        status,
        is_restored: settings(&program_side) == before,
        output: screen.text(),
    }
}

struct Screen {
    received: Receiver<Vec<u8>>,
    bytes: Vec<u8>,
}

impl Screen {
    fn new(terminal: OwnedFd) -> Self {
        let (sender, received) = channel();
        let mut terminal = File::from(terminal);
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(len @ 1..) = terminal.read(&mut buffer) {
                if sender.send(buffer[..len].to_vec()).is_err() {
                    break;
                }
            }
        });
        Self {
            received,
            bytes: Vec::new(),
        }
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }

    fn read_until(&mut self, is_done: impl Fn(&str) -> bool, start: Instant) {
        while !is_done(&self.text()) {
            let left = LIMIT.saturating_sub(start.elapsed());
            match self.received.recv_timeout(left) {
                Ok(bytes) => self.bytes.extend(bytes),
                Err(error) => panic!("{error}: {:?}", self.text()),
            }
        }
    }

    fn read_until_quiet(&mut self) {
        while let Ok(bytes) = self.received.recv_timeout(QUIET) {
            self.bytes.extend(bytes);
        }
    }
}

/// Both sides of a new terminal: ours, and the one for the program.
fn open() -> (OwnedFd, OwnedFd) {
    let (mut ours, mut theirs) = (0, 0);
    let size = libc::winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let none = std::ptr::null_mut();
    // SAFETY: the pointers are valid, and the new descriptors belong to nobody.
    unsafe {
        let result = libc::openpty(&mut ours, &mut theirs, none, none.cast(), &size);
        assert_eq!(result, 0, "{}", std::io::Error::last_os_error());
        for side in [ours, theirs] {
            // Other tests start programs too, which must not keep it open.
            libc::fcntl(side, libc::F_SETFD, libc::FD_CLOEXEC);
        }
        (OwnedFd::from_raw_fd(ours), OwnedFd::from_raw_fd(theirs))
    }
}

fn settings(terminal: &OwnedFd) -> (u32, u32, u32, u32) {
    // SAFETY: all zeros is a valid value, which is then overwritten.
    let settings = unsafe {
        let mut settings: libc::termios = std::mem::zeroed();
        assert_eq!(libc::tcgetattr(terminal.as_raw_fd(), &mut settings), 0);
        settings
    };
    (
        settings.c_iflag as u32,
        settings.c_oflag as u32,
        settings.c_cflag as u32,
        settings.c_lflag as u32,
    )
}
