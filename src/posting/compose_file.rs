//! The temporary composition file and the external editor. This is the only
//! place an article body (the quoted text) is written to disk, and the file
//! is removed when this value is dropped.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// How many names `CompositionFile::create_in` tries before giving up.
const NAME_ATTEMPTS: usize = 16;

/// `.article.` followed by the process ID, the seconds since the epoch, and
/// a zero-padded 5-digit random number, with no separators. Vim recognizes
/// `.article.\d+` as a news article.
fn composition_file_name(pid: u32, seconds: u64, random: u32) -> String {
    format!(".article.{pid}{seconds}{random:05}")
}

#[derive(Debug)]
pub struct CompositionFile {
    path: PathBuf,
}

impl CompositionFile {
    /// Creates a new file readable and writable only by the user, named
    /// `.article.<digits>` in the temporary directory (`$TMPDIR` when set).
    pub fn create(contents: &str) -> io::Result<Self> {
        Self::create_in(&std::env::temp_dir(), contents)
    }

    pub fn create_in(directory: &Path, contents: &str) -> io::Result<Self> {
        Self::create_in_with(directory, contents, super::random_five_digits)
    }

    /// Like `create_in`, drawing the random part of the name from
    /// `next_random`. A name that is already taken gets a new random part,
    /// up to `NAME_ATTEMPTS` tries.
    fn create_in_with(
        directory: &Path,
        contents: &str,
        mut next_random: impl FnMut() -> u32,
    ) -> io::Result<Self> {
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        let mut attempt = 1;
        let (path, mut file) = loop {
            let name = composition_file_name(std::process::id(), seconds, next_random());
            let path = directory.join(name);
            match private_file(&path) {
                Ok(file) => break (path, file),
                Err(error)
                    if error.kind() == io::ErrorKind::AlreadyExists && attempt < NAME_ATTEMPTS =>
                {
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        };
        let composition = Self { path };
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        Ok(composition)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn read(&self) -> io::Result<Vec<u8>> {
        fs::read(&self.path)
    }
}

impl Drop for CompositionFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(unix)]
fn private_file(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn private_file(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

#[derive(Debug)]
pub enum EditorError {
    /// No editor command is configured.
    NoCommand,
    Launch(io::Error),
    /// The editor exited unsuccessfully; `None` when killed by a signal.
    Failed(Option<i32>),
}

impl std::fmt::Display for EditorError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoCommand => write!(formatter, "no editor is configured"),
            Self::Launch(error) => write!(formatter, "could not start the editor: {error}"),
            Self::Failed(Some(code)) => write!(formatter, "the editor exited with status {code}"),
            Self::Failed(None) => write!(formatter, "the editor was terminated by a signal"),
        }
    }
}

impl std::error::Error for EditorError {}

/// Runs `command` (program, then arguments) on `path` and waits for it. The
/// program is found through `PATH`; no shell is used. While the editor runs,
/// Ctrl-C belongs to it: btrn ignores SIGINT, which the terminal sends to
/// the whole foreground process group, and the editor gets the usual action.
pub fn run_editor(command: &[String], path: &Path) -> Result<(), EditorError> {
    let (program, arguments) = command
        .split_first()
        .filter(|(program, _)| !program.is_empty())
        .ok_or(EditorError::NoCommand)?;
    let mut editor = Command::new(program);
    editor.args(arguments).arg(path);
    let status = status_ignoring_interrupts(&mut editor).map_err(EditorError::Launch)?;
    if status.success() {
        Ok(())
    } else {
        Err(EditorError::Failed(status.code()))
    }
}

/// Serializes editor runs, so overlapping runs (only possible in tests)
/// cannot restore each other's SIGINT disposition out of order.
static EDITOR_RUN: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(unix)]
fn status_ignoring_interrupts(command: &mut Command) -> io::Result<std::process::ExitStatus> {
    use std::os::unix::process::CommandExt;

    let _running = EDITOR_RUN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // SAFETY: `signal` only changes this process's SIGINT disposition, and
    // the previous one is restored below before returning.
    let previous = unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
    // The child inherits an ignored signal across `exec`, so it puts back
    // what btrn had. A handler address resets to the default on `exec`.
    // SAFETY: `signal` is async-signal-safe, as `pre_exec` requires.
    unsafe {
        command.pre_exec(move || {
            libc::signal(libc::SIGINT, previous);
            Ok(())
        });
    }
    let status = command.status();
    // SAFETY: as above.
    unsafe { libc::signal(libc::SIGINT, previous) };
    status
}

#[cfg(not(unix))]
fn status_ignoring_interrupts(command: &mut Command) -> io::Result<std::process::ExitStatus> {
    let _running = EDITOR_RUN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    command.status()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(name: &str) -> PathBuf {
        let directory = crate::test_support::unique_temp_path(&format!("compose-{name}"));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn creates_a_private_file_and_deletes_it_on_drop() {
        let directory = scratch_dir("lifecycle");
        let file = CompositionFile::create_in(&directory, "hello\n").unwrap();
        let path = file.path().to_owned();
        assert_eq!(file.read().unwrap(), b"hello\n");
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let digits = name.strip_prefix(".article.").unwrap();
        assert!(!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()));
        assert!(digits.starts_with(&std::process::id().to_string()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        drop(file);
        assert!(!path.exists());
        fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn file_names_run_the_digits_together_with_a_padded_random_part() {
        assert_eq!(
            composition_file_name(42, 1_700_000_000, 7),
            ".article.42170000000000007"
        );
        assert_eq!(composition_file_name(1, 2, 99_999), ".article.1299999");
    }

    #[test]
    fn a_taken_name_gets_a_new_random_part_up_to_a_limit() {
        let directory = scratch_dir("collision");
        let taken = |random| {
            let seconds = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs();
            // Cover the next second too, in case the clock ticks over.
            for seconds in [seconds, seconds + 1] {
                let name = composition_file_name(std::process::id(), seconds, random);
                fs::write(directory.join(name), "someone else's").unwrap();
            }
        };
        taken(1);

        let mut randoms = [1, 2].into_iter();
        let file =
            CompositionFile::create_in_with(&directory, "mine\n", || randoms.next().unwrap())
                .unwrap();
        assert!(file.path().to_string_lossy().ends_with("00002"));
        assert_eq!(file.read().unwrap(), b"mine\n");
        drop(file);

        let mut calls = 0;
        let error = CompositionFile::create_in_with(&directory, "mine\n", || {
            calls += 1;
            1
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(calls, NAME_ATTEMPTS);
        fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn runs_the_editor_on_the_file_and_reports_failures() {
        let directory = scratch_dir("editor");
        let file = CompositionFile::create_in(&directory, "draft\n").unwrap();
        run_editor(
            &["sh".into(), "-c".into(), "printf edited > \"$0\"".into()],
            file.path(),
        )
        .unwrap();
        assert_eq!(file.read().unwrap(), b"edited");

        assert!(matches!(
            run_editor(&["false".into()], file.path()),
            Err(EditorError::Failed(Some(1)))
        ));
        assert!(matches!(
            run_editor(&["btrn-no-such-editor".into()], file.path()),
            Err(EditorError::Launch(_))
        ));
        assert!(matches!(
            run_editor(&[], file.path()),
            Err(EditorError::NoCommand)
        ));
        drop(file);
        fs::remove_dir_all(&directory).unwrap();
    }

    /// Ctrl-C at the terminal signals every process in the foreground group.
    /// The editor stands in for that by signalling its parent (this test
    /// process, which would die without the fix) and then itself.
    #[cfg(unix)]
    #[test]
    fn ctrl_c_while_the_editor_runs_belongs_to_the_editor() {
        let directory = scratch_dir("interrupt");
        let file = CompositionFile::create_in(&directory, "draft\n").unwrap();
        let interrupted = run_editor(
            &[
                "sh".into(),
                "-c".into(),
                "kill -INT $PPID; kill -INT $$; exit 0".into(),
            ],
            file.path(),
        );
        assert!(matches!(interrupted, Err(EditorError::Failed(None))));
        drop(file);
        fs::remove_dir_all(&directory).unwrap();
    }
}
