//! Runs the btrn binary on a pseudo-terminal: keys go in through the
//! controller side, and everything the program writes comes back out of it.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

pub struct Pty {
    child: Child,
    controller: File,
    output: Receiver<Vec<u8>>,
}

impl Pty {
    /// Starts btrn with `args` on a `cols` x `rows` terminal, with `home` as
    /// its home directory and no other environment but `PATH` and `TERM`.
    pub fn spawn(args: &[&str], home: &Path, cols: u16, rows: u16) -> Self {
        let (controller, replica) = open_pty(cols, rows);
        let stdio = || Stdio::from(replica.try_clone().expect("duplicate pty replica"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_btrn"));
        command
            .args(args)
            .env_clear()
            .env("HOME", home)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("TERM", "xterm-256color")
            .stdin(stdio())
            .stdout(stdio())
            .stderr(stdio());
        // SAFETY: only async-signal-safe calls run between fork and exec.
        unsafe {
            command.pre_exec(|| {
                // A new session whose controlling terminal is the pty, so
                // the program sees a terminal and gets SIGWINCH on resize.
                if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().expect("start btrn");
        // Only the child holds the replica now, so the controller reports
        // end of output once the child exits.
        drop(command);
        drop(replica);

        let controller = File::from(controller);
        let mut reader = controller.try_clone().expect("duplicate pty controller");
        let (sender, output) = mpsc::channel();
        thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            // Linux reports EIO, not end of file, once the replica closes.
            while let Ok(count @ 1..) = reader.read(&mut buffer) {
                if sender.send(buffer[..count].to_vec()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            controller,
            output,
        }
    }

    /// Types `keys` into the program.
    pub fn send(&mut self, keys: &[u8]) {
        self.controller.write_all(keys).expect("write keys to pty");
    }

    /// The next output from the program, waiting until `deadline`; `None` on
    /// timeout or once the program's output has ended.
    pub fn read_until(&self, deadline: Instant) -> Option<Vec<u8>> {
        let wait = deadline.saturating_duration_since(Instant::now());
        match self.output.recv_timeout(wait) {
            Ok(bytes) => Some(bytes),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => None,
        }
    }

    /// Waits up to `timeout` for the program to exit, passing any output it
    /// writes meanwhile to `on_output`.
    pub fn wait_exit(&mut self, timeout: Duration, mut on_output: impl FnMut(&[u8])) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().expect("check btrn status") {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "btrn did not exit within {timeout:?}"
            );
            let poll = (Instant::now() + Duration::from_millis(20)).min(deadline);
            if let Some(bytes) = self.read_until(poll) {
                on_output(&bytes);
            }
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A new pseudo-terminal of the given size: its controller and replica.
/// Both close on exec, so only the descriptors given to the child as its
/// standard streams reach it.
fn open_pty(cols: u16, rows: u16) -> (OwnedFd, OwnedFd) {
    let mut controller = -1;
    let mut replica = -1;
    let mut size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: the out-pointers are valid, and openpty accepts a null name
    // and termios.
    let result = unsafe {
        libc::openpty(
            &mut controller,
            &mut replica,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    assert_eq!(result, 0, "openpty: {}", std::io::Error::last_os_error());
    for fd in [controller, replica] {
        // SAFETY: fd was just opened by openpty.
        let set = unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        assert_eq!(set, 0, "fcntl: {}", std::io::Error::last_os_error());
    }
    // SAFETY: openpty returned these descriptors, and nothing else owns them.
    unsafe {
        (
            OwnedFd::from_raw_fd(controller),
            OwnedFd::from_raw_fd(replica),
        )
    }
}
