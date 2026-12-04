//! Run a check command through the system shell and turn the result into [`Evidence`].

use crate::error::{Error, Result};
use crate::evidence::Evidence;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Largest log of a logged run; the process is killed past it (a runaway command must not fill the disk).
pub const MAX_LOG_BYTES: u64 = 50 * 1024 * 1024;

/// The command line goes to the shell as one raw argument on Windows (`cmd /D /S /C "<cmd>"`): the default
/// argument escaping breaks commands that contain quotes. On Unix the shell gets its own process group, so a
/// timeout can kill everything the command started.
fn shell(cmd: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        c.args(["/D", "/S", "/C"]).raw_arg(format!("\"{cmd}\""));
        c
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::process::CommandExt;
        let mut c = Command::new("sh");
        c.args(["-c", cmd]).process_group(0);
        c
    }
}

/// Run `cmd` with `sh -c` (`cmd /C` on Windows) in `cwd` (the current dir when `None`).
/// `quiet`: capture the output and show no console window (the app); otherwise the child inherits stdio (the CLI).
/// The returned evidence has no `at`/`by`/`summary`; a signal kill counts as exit code -1.
pub fn run_check(cmd: &str, cwd: Option<&Path>, quiet: bool) -> Result<Evidence> {
    let mut c = shell(cmd);
    #[cfg(windows)]
    if quiet {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    let start = std::time::Instant::now();
    let io = |e: std::io::Error| Error::Io(std::io::Error::new(e.kind(), format!("cannot run `{cmd}`: {e}")));
    let code = if quiet { c.output().map_err(io)?.status.code() } else { c.status().map_err(io)?.code() };
    Ok(Evidence {
        command: cmd.into(),
        exit_code: code.unwrap_or(-1),
        duration_ms: Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        ..Default::default()
    })
}

/// Run `cmd` through the shell in `cwd`, writing stdout and stderr to `log_path` (created, with its folders).
/// After `timeout` (or a log over [`MAX_LOG_BYTES`]) the process is killed: exit code -1 and summary `timed out` / `log too large`. The evidence is marked
/// `run_by_pathloom`, with `commit` and `branch` of `cwd` when it is a git checkout; `log` is left for the caller
/// (it should be a project-relative path).
pub fn run_check_logged(cmd: &str, cwd: &Path, log_path: &Path, timeout: Duration) -> Result<Evidence> {
    if let Some(dir) = log_path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let out = std::fs::File::create(log_path)?;
    let err = out.try_clone()?;
    let mut c = shell(cmd);
    c.current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::from(out)).stderr(Stdio::from(err));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let io = |e: std::io::Error| Error::Io(std::io::Error::new(e.kind(), format!("cannot run `{cmd}`: {e}")));
    let start = Instant::now();
    let mut child = c.spawn().map_err(io)?;
    let (code, stopped) = loop {
        if let Some(st) = child.try_wait()? {
            break (st.code().unwrap_or(-1), None);
        }
        let why = if start.elapsed() >= timeout {
            Some("timed out")
        } else if std::fs::metadata(log_path).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
            Some("log too large")
        } else {
            None
        };
        if why.is_some() {
            kill_tree(&mut child);
            let _ = child.wait();
            break (-1, why);
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    Ok(Evidence {
        command: cmd.into(),
        exit_code: code,
        duration_ms: Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        summary: stopped.map(str::to_string),
        commit: crate::commits::head(cwd),
        branch: crate::gitsrc::current_branch(cwd),
        run_by_pathloom: true,
        ..Default::default()
    })
}

/// Kill the shell and everything it started: `taskkill /T` on Windows, the process group on Unix.
fn kill_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .creation_flags(0x0800_0000)
            .output();
    }
    #[cfg(not(windows))]
    let _ = Command::new("kill").args(["-KILL", "--", &format!("-{}", child.id())]).output();
    let _ = child.kill();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logged_run_captures_output_and_exit_code() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("sub/run.log");
        let t = Duration::from_secs(30);
        let e = run_check_logged("echo hi", d.path(), &log, t).unwrap();
        assert!(e.passed() && e.run_by_pathloom && e.duration_ms.is_some() && e.summary.is_none());
        assert!(std::fs::read_to_string(&log).unwrap().contains("hi"));
        assert_eq!(run_check_logged("exit 3", d.path(), &log, t).unwrap().exit_code, 3);
        assert!(std::fs::read_to_string(&log).unwrap().is_empty(), "log is recreated per run");
    }

    #[test]
    fn logged_run_times_out() {
        let d = tempfile::tempdir().unwrap();
        let sleep = if cfg!(windows) { "ping -n 30 127.0.0.1" } else { "sleep 30" };
        let started = Instant::now();
        let e = run_check_logged(sleep, d.path(), &d.path().join("l.log"), Duration::from_millis(300)).unwrap();
        assert_eq!((e.exit_code, e.summary.as_deref()), (-1, Some("timed out")));
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn quoted_arguments_reach_the_command_intact() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("q.log");
        let e = run_check_logged("echo \"a b\"", d.path(), &log, Duration::from_secs(30)).unwrap();
        assert!(e.passed());
        let out = std::fs::read_to_string(&log).unwrap();
        assert!(out.contains("a b"), "{out:?}");
        // the same through the non-logged runner (CLI and app)
        assert_eq!(super::run_check("echo \"x y\" && exit 4", Some(d.path()), true).unwrap().exit_code, 4);
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_grandchildren_too() {
        let d = tempfile::tempdir().unwrap();
        let marker = d.path().join("alive");
        // a background child of the shell that would write the marker after 2 s
        let cmd = format!("(sleep 2; touch {}) & sleep 30", marker.display());
        let e = run_check_logged(&cmd, d.path(), &d.path().join("l.log"), Duration::from_millis(300)).unwrap();
        assert_eq!(e.exit_code, -1);
        std::thread::sleep(Duration::from_millis(2500));
        assert!(!marker.exists(), "the grandchild was killed with the group");
    }

    #[test]
    fn exit_codes() {
        assert_eq!(super::run_check("exit 0", None, true).unwrap().exit_code, 0);
        assert_eq!(super::run_check("exit 3", None, true).unwrap().exit_code, 3);
    }
}
