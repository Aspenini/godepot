//! Where a build command actually executes: this machine, or a WSL distro.
//!
//! Building Linux templates from a Windows host means running `scons` inside
//! WSL against the same working tree (visible there under `/mnt/<drive>/…`).
//! Everything else — reading configs, writing profiles, copying binaries out —
//! stays on the host, so only the command execution needs to be redirected.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runner {
    /// Run directly on this machine.
    Local,
    /// Run inside the default WSL distro via `wsl -e bash -lc`.
    Wsl,
}

impl Runner {
    pub fn label(self) -> &'static str {
        match self {
            Runner::Local => "local",
            Runner::Wsl => "wsl",
        }
    }

    /// Render a host path the way this runner sees it.
    pub fn path(self, path: &Path) -> String {
        match self {
            Runner::Local => path.display().to_string(),
            Runner::Wsl => to_wsl_path(path),
        }
    }

    /// Check that the runner itself is usable before relying on it.
    pub fn preflight(self) -> Result<()> {
        match self {
            Runner::Local => Ok(()),
            Runner::Wsl => {
                let ok = Command::new("wsl")
                    .arg("--status")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                match ok {
                    Ok(_) => Ok(()),
                    // `wsl --status` fails on some setups even when WSL works,
                    // so only a missing executable is fatal here.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(anyhow!(
                        "wsl.exe not found — install WSL, or drop --via-wsl and \
                         build Linux templates on a Linux host"
                    )),
                    Err(_) => Ok(()),
                }
            }
        }
    }

    /// Run a command, streaming its output straight to this process's stdio.
    /// Returns the exit status code.
    pub fn run(&self, cmd: &Invocation) -> Result<i32> {
        let mut command = self.build_command(cmd);
        eprintln!("==> [{}] {}", self.label(), cmd.display(*self));
        let status = command
            .stdin(Stdio::null())
            .status()
            .with_context(|| format!("cannot start {:?}", cmd.program))?;
        Ok(status.code().unwrap_or(-1))
    }

    /// Run a command and capture stdout. Returns `None` if it exits non-zero.
    pub fn capture(&self, cmd: &Invocation) -> Result<Option<String>> {
        let output = self
            .build_command(cmd)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .with_context(|| format!("cannot start {:?}", cmd.program))?;
        if !output.status.success() {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&output.stdout).into_owned()))
    }

    fn build_command(&self, cmd: &Invocation) -> Command {
        match self {
            Runner::Local => {
                let mut c = Command::new(&cmd.program);
                c.args(&cmd.args);
                if let Some(cwd) = &cmd.cwd {
                    c.current_dir(cwd);
                }
                for (key, value) in &cmd.env {
                    c.env(key, value);
                }
                c
            }
            Runner::Wsl => {
                let mut script = String::new();
                if let Some(cwd) = &cmd.cwd {
                    script.push_str(&format!("cd {} && ", sh_quote(&to_wsl_path(cwd))));
                }
                for (key, value) in &cmd.env {
                    script.push_str(&format!("export {key}={} && ", sh_quote(value)));
                }
                script.push_str(&sh_quote(&cmd.program));
                for arg in &cmd.args {
                    script.push(' ');
                    script.push_str(&sh_quote(arg));
                }

                let mut c = Command::new("wsl");
                c.args(["-e", "bash", "-lc"]).arg(script);
                c
            }
        }
    }
}

/// A command to execute, described independently of where it will run.
#[derive(Debug, Clone)]
pub struct Invocation {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: BTreeMap<String, String>,
}

impl Invocation {
    pub fn new(program: impl Into<String>) -> Self {
        Invocation {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
        }
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    pub fn envs(mut self, env: BTreeMap<String, String>) -> Self {
        self.env.extend(env);
        self
    }

    fn display(&self, runner: Runner) -> String {
        let mut parts = vec![self.program.clone()];
        parts.extend(self.args.iter().cloned());
        let joined = parts.join(" ");
        match &self.cwd {
            Some(cwd) => format!("{joined}   (in {})", runner.path(cwd)),
            None => joined,
        }
    }
}

/// `C:\foo\bar` -> `/mnt/c/foo/bar`. Paths that are already POSIX pass through.
pub fn to_wsl_path(path: &Path) -> String {
    let raw = path.display().to_string();
    let bytes = raw.as_bytes();

    let is_drive_path = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');

    if !is_drive_path {
        return raw.replace('\\', "/");
    }

    let drive = (bytes[0] as char).to_ascii_lowercase();
    let rest = raw[3..].replace('\\', "/");
    format!("/mnt/{drive}/{rest}")
}

/// Wrap a string so a POSIX shell sees it as one literal argument.
fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:+,@".contains(c))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Run a command and fail with `context` if it exits non-zero.
pub fn run_checked(runner: Runner, cmd: &Invocation, context: &str) -> Result<()> {
    let code = runner.run(cmd)?;
    if code != 0 {
        bail!("{context} (exit code {code})");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_paths_become_mount_points() {
        assert_eq!(
            to_wsl_path(Path::new(r"C:\foo\bar")),
            "/mnt/c/foo/bar"
        );
        assert_eq!(
            to_wsl_path(Path::new(r"d:/data/game")),
            "/mnt/d/data/game"
        );
    }

    #[test]
    fn posix_paths_pass_through() {
        assert_eq!(to_wsl_path(Path::new("/home/a/b")), "/home/a/b");
        assert_eq!(to_wsl_path(Path::new("rel/path")), "rel/path");
    }

    #[test]
    fn quoting_protects_spaces_and_quotes() {
        assert_eq!(sh_quote("scons"), "scons");
        assert_eq!(sh_quote("platform=linuxbsd"), "platform=linuxbsd");
        assert_eq!(sh_quote("/mnt/c/a b"), "'/mnt/c/a b'");
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        assert_eq!(sh_quote(""), "''");
        assert_eq!(sh_quote("a;rm -rf /"), "'a;rm -rf /'");
    }
}
