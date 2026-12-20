//! Builds and executes `ling` subprocess invocations and shell-quoted copyable commands.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};

use lingrep_core::fsm::policy_program::Overlaps;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

/// Maximum stderr bytes read from a `ling` child before failing.
const ERROR_BYTES: u64 = 1024 * 1024;
/// Maximum trailing stderr bytes reported on failure.
const STDERR_TAIL_BYTES: usize = 2 * 1024;

#[derive(Debug, Clone)]
enum Word {
    /// Shown unquoted: a flag, a number, or a fixed file name.
    Bare(String),
    /// Shown shell-quoted: a path, a clause or another reader-supplied value.
    Quoted(OsString),
}

/// One `ling` argument list.
#[derive(Debug, Clone, Default)]
pub(crate) struct LingInvocation {
    words: Vec<Word>,
}

impl LingInvocation {
    /// Starts with the unquoted global options and subcommand in `head`.
    pub(crate) fn new<const N: usize>(head: [&str; N]) -> Self {
        Self {
            words: head.iter().map(|word| Word::Bare((*word).into())).collect(),
        }
    }

    /// Appends an unquoted word.
    pub(crate) fn bare(mut self, word: impl Into<String>) -> Self {
        self.words.push(Word::Bare(word.into()));
        self
    }

    /// Appends a shell-quoted word.
    pub(crate) fn quoted(mut self, value: impl Into<OsString>) -> Self {
        self.words.push(Word::Quoted(value.into()));
        self
    }

    /// Appends `flag` and its unquoted value.
    pub(crate) fn setting(self, flag: &str, value: impl Into<String>) -> Self {
        self.bare(flag).bare(value)
    }

    /// Appends `flag` and its shell-quoted value.
    pub(crate) fn option(self, flag: &str, value: impl Into<OsString>) -> Self {
        self.bare(flag).quoted(value)
    }

    /// Appends `--where clause` when there is a clause.
    pub(crate) fn scope(self, clause: Option<&str>) -> Self {
        match clause {
            Some(clause) => self.option("--where", clause),
            None => self,
        }
    }

    /// Appends `--overlaps` for every mode except [`Overlaps::Catalog`].
    pub(crate) fn overlaps(self, overlaps: Overlaps) -> Self {
        match crate::snapshot::overlaps_value(overlaps) {
            Some(value) => self.setting("--overlaps", value),
            None => self,
        }
    }

    /// Appends the worker count and temporary-storage ceiling for server-launched runs.
    pub(crate) fn server_limits(self) -> Self {
        self.setting("--workers", "8")
            .setting("--max-temp-bytes", "1073741824")
    }

    /// Appends `--vectors` with the server's word-vector table, when one is
    /// configured.
    pub(crate) fn vectors(self) -> Self {
        match crate::patterns::word_vectors() {
            Some(table) => self.option("--vectors", table.path()),
            None => self,
        }
    }

    fn arguments(&self) -> impl Iterator<Item = &std::ffi::OsStr> {
        self.words.iter().map(|word| match word {
            Word::Bare(word) => word.as_ref(),
            Word::Quoted(value) => value.as_os_str(),
        })
    }

    /// The arguments as shell text, without the program name.
    pub(crate) fn shell_arguments(&self) -> String {
        self.words
            .iter()
            .map(|word| match word {
                Word::Bare(word) => word.clone(),
                Word::Quoted(value) => shell_word(&value.to_string_lossy()),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Formats the command as a pasteable POSIX shell command.
    pub(crate) fn to_shell(&self) -> String {
        format!("ling {}", self.shell_arguments())
    }

    /// A subprocess running `program` with these arguments in `directory`,
    /// with `TMPDIR` pointed at `directory` and the child killed on drop.
    pub(crate) fn to_command(&self, program: &Path, directory: &Path) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(program);
        command
            .args(self.arguments())
            .current_dir(directory)
            .env("TMPDIR", directory)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        command
    }
}

/// `text` as one single-quoted POSIX shell word.
pub(crate) fn shell_word(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Why a `ling` subprocess produced no usable output.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LingRunError {
    #[error("ling could not be started: {0}")]
    Spawn(std::io::Error),
    #[error("ling input or output failed: {0}")]
    Io(std::io::Error),
    #[error("ling did not finish before its deadline")]
    Timeout,
    #[error("ling exited with {status}; stderr ends: {stderr_tail}")]
    Exit {
        status: ExitStatus,
        stderr_tail: String,
    },
    #[error("ling output did not match the expected records")]
    Protocol,
}

/// Destination for a `ling` subprocess's standard output.
pub(crate) enum LingOutput {
    /// Returned, failing the run past this many bytes.
    Capture(u64),
    /// Written to the file up to its byte limit.
    File { file: std::fs::File, limit: u64 },
}

/// Runs `invocation` in `directory` until `deadline`.
///
/// # Errors
///
/// [`LingRunError::Spawn`], [`LingRunError::Io`] when output exceeds its
/// bound or cannot be read, [`LingRunError::Timeout`] at `deadline`, and
/// [`LingRunError::Exit`] for an unsuccessful exit status. A child that has
/// not exited when the run fails is killed and reaped.
pub(crate) async fn run_ling(
    program: &Path,
    directory: &Path,
    invocation: &LingInvocation,
    output: LingOutput,
    deadline: tokio::time::Instant,
) -> Result<Vec<u8>, LingRunError> {
    let mut child = invocation
        .to_command(program, directory)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(LingRunError::Spawn)?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let outcome = tokio::time::timeout_at(deadline, async {
        let read_stdout = async {
            let stdout = stdout.ok_or_else(|| std::io::Error::other("missing ling stdout"))?;
            match output {
                LingOutput::Capture(limit) => bounded_read(stdout, limit).await,
                LingOutput::File { file, limit } => {
                    bounded_copy(stdout, tokio::fs::File::from_std(file), limit).await?;
                    Ok(Vec::new())
                }
            }
        };
        let read_stderr = async {
            match stderr {
                Some(stderr) => bounded_read(stderr, ERROR_BYTES).await,
                None => Ok(Vec::new()),
            }
        };
        let (stdout, stderr) =
            tokio::try_join!(read_stdout, read_stderr).map_err(LingRunError::Io)?;
        let status = child.wait().await.map_err(LingRunError::Io)?;
        if status.success() {
            Ok(stdout)
        } else {
            Err(LingRunError::Exit {
                status,
                stderr_tail: stderr_tail(&stderr),
            })
        }
    })
    .await
    .unwrap_or(Err(LingRunError::Timeout));
    if outcome.is_err() {
        let _ = child.kill().await;
    }
    outcome
}

fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim_end();
    let skip = text
        .char_indices()
        .find(|&(index, _)| text.len() - index <= STDERR_TAIL_BYTES)
        .map_or(text.len(), |(index, _)| index);
    text.get(skip..).unwrap_or_default().to_owned()
}

/// The companion `ling` binary beside `executable`.
pub(crate) fn program(executable: &Path) -> std::io::Result<PathBuf> {
    let sibling = executable.with_file_name(if cfg!(windows) { "ling.exe" } else { "ling" });
    if sibling.is_file() {
        Ok(sibling)
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "companion ling CLI is missing",
        ))
    }
}

/// All of `reader`, or an error once it yields more than `limit` bytes.
pub(crate) async fn bounded_read(
    reader: impl AsyncRead + Unpin,
    limit: u64,
) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes).await?;
    if bytes.len() as u64 > limit {
        return Err(std::io::Error::other("ling output limit"));
    }
    Ok(bytes)
}

async fn bounded_copy(
    mut reader: impl AsyncRead + Unpin,
    mut file: tokio::fs::File,
    limit: u64,
) -> std::io::Result<()> {
    tokio::io::copy(&mut (&mut reader).take(limit), &mut file).await?;
    file.flush().await?;
    if reader.read(&mut [0]).await? != 0 {
        return Err(std::io::Error::other("ling output limit"));
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_reject_overflow_instead_of_returning_a_prefix() {
        assert_eq!(bounded_read(&b"1234"[..], 4).await.unwrap(), b"1234");
        assert!(bounded_read(&b"12345"[..], 4).await.is_err());
        assert!(bounded_read(&b"1"[..], 0).await.is_err());
    }

    #[tokio::test]
    async fn file_output_never_writes_past_its_limit() {
        for (input, overflow) in [(b"1234".as_slice(), false), (b"12345".as_slice(), true)] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("matches.jsonl");
            let file = tokio::fs::File::create(&path).await.unwrap();
            assert_eq!(bounded_copy(input, file, 4).await.is_err(), overflow);
            assert_eq!(std::fs::read(path).unwrap(), b"1234");
        }
    }

    #[test]
    fn a_shell_word_quotes_single_quotes() {
        assert_eq!(
            shell_word("@document.a = \"it's\""),
            "'@document.a = \"it'\\''s\"'"
        );
    }

    #[test]
    fn the_program_is_the_sibling_cli() {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("lingrep-web");
        assert!(program(&executable).is_err());
        let sibling = executable.with_file_name(if cfg!(windows) { "ling.exe" } else { "ling" });
        std::fs::write(&sibling, b"companion").unwrap();
        assert_eq!(program(&executable).unwrap(), sibling);
    }

    #[test]
    fn the_stderr_tail_keeps_the_last_bytes_on_a_character_boundary() {
        assert_eq!(stderr_tail(b"error: no corpus\n"), "error: no corpus");
        let long = format!("{}末尾", "あ".repeat(STDERR_TAIL_BYTES));
        let tail = stderr_tail(long.as_bytes());
        assert!(tail.len() <= STDERR_TAIL_BYTES && tail.ends_with("末尾"));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_failed_run_reports_its_exit_status_and_stderr_tail() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("failing.sh");
        std::fs::write(
            &program,
            "#!/bin/sh\necho 'error: corpus missing' >&2\nexit 3\n",
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let error = run_ling(
            &program,
            directory.path(),
            &LingInvocation::new(["summarize"]),
            LingOutput::Capture(16),
            tokio::time::Instant::now() + std::time::Duration::from_secs(10),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(&error, LingRunError::Exit { status, stderr_tail }
                if status.code() == Some(3) && stderr_tail == "error: corpus missing"),
            "{error:?}"
        );
        assert_eq!(
            error.to_string(),
            "ling exited with exit status: 3; stderr ends: error: corpus missing"
        );
    }
}
