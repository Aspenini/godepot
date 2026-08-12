//! Windows templates, built with MSVC.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::naming::Target;
use crate::platform::find_built_binary;

const VS_EDITIONS: [&str; 4] = ["Community", "Professional", "Enterprise", "BuildTools"];

/// Locate `vcvars64.bat` from a Visual Studio 2022 install.
pub fn find_vcvars() -> Result<PathBuf> {
    if let Some(explicit) = std::env::var_os("GODEPOT_VCVARS") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Ok(path);
        }
        bail!(
            "GODEPOT_VCVARS points at {}, which does not exist",
            path.display()
        );
    }

    let program_files = [
        std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into()),
        std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into()),
    ];

    for base in &program_files {
        for edition in VS_EDITIONS {
            let candidate = Path::new(base)
                .join("Microsoft Visual Studio")
                .join("2022")
                .join(edition)
                .join("VC")
                .join("Auxiliary")
                .join("Build")
                .join("vcvars64.bat");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    bail!(
        "vcvars64.bat not found. Install Visual Studio 2022 (or the Build Tools) with the \
         \"Desktop development with C++\" workload, or set GODEPOT_VCVARS to its path."
    )
}

/// Run `vcvars64.bat` and capture the environment it sets up, so the compiler,
/// linker and Windows SDK are all on PATH for the SCons child process.
#[cfg(windows)]
pub fn msvc_env() -> Result<BTreeMap<String, String>> {
    use std::os::windows::process::CommandExt;

    let vcvars = find_vcvars()?;
    eprintln!("==> MSVC environment from {}", vcvars.display());

    // Use the absolute cmd.exe: a POSIX shim earlier on PATH would shadow it.
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let cmd_exe = Path::new(&system_root).join("System32").join("cmd.exe");

    // raw_arg, not arg: the normal argument encoder escapes the quotes around
    // the batch path as \" , which cmd.exe does not understand. The command
    // starts with a bare word, so cmd leaves the rest of the line alone.
    let output = Command::new(&cmd_exe)
        .arg("/c")
        .raw_arg(format!("call \"{}\" >nul && set", vcvars.display()))
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("cannot run {}", cmd_exe.display()))?;

    if !output.status.success() {
        bail!(
            "{} failed:\n{}",
            vcvars.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    let env = parse_set_output(&String::from_utf8_lossy(&output.stdout));

    if !env.contains_key("VCToolsInstallDir") && !env.contains_key("VCINSTALLDIR") {
        bail!(
            "{} ran but did not set up the MSVC toolchain \
             (no VCToolsInstallDir in its environment)",
            vcvars.display()
        );
    }
    Ok(env)
}

#[cfg(not(windows))]
pub fn msvc_env() -> Result<BTreeMap<String, String>> {
    bail!("Windows templates need a Windows host with MSVC installed")
}

/// Parse the `KEY=VALUE` lines that `set` prints.
fn parse_set_output(stdout: &str) -> BTreeMap<String, String> {
    stdout
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(key, _)| !key.is_empty())
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

/// Locate the freshly built Windows template.
pub fn built_binary(bin_dir: &Path, target: Target, arch: &str) -> Result<PathBuf> {
    let scons_target = target.scons_target();
    let exact = format!("godot.windows.{scons_target}.{arch}.exe");
    find_built_binary(
        bin_dir,
        &exact,
        |name| {
            name.contains("windows")
                && name.contains(scons_target)
                && name.contains(arch)
                && name.ends_with(".exe")
        },
        target,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_canonical_release_binary() {
        let tmp = tempfile::tempdir().unwrap();
        for name in [
            "godot.windows.template_release.x86_64.exe",
            "godot.windows.template_release.x86_64.console.exe",
            "godot.windows.template_debug.x86_64.exe",
        ] {
            std::fs::write(tmp.path().join(name), b"x").unwrap();
        }

        let found = built_binary(tmp.path(), Target::Release, "x86_64").unwrap();
        assert!(found.ends_with("godot.windows.template_release.x86_64.exe"));
    }

    #[test]
    fn set_output_parses_into_an_environment() {
        let env = parse_set_output(
            "PATH=C:\\a;C:\\b\r\nVCToolsInstallDir=C:\\vc\\\r\n=::=::\\\r\nnot an entry\r\n",
        );

        assert_eq!(env["PATH"], "C:\\a;C:\\b");
        assert_eq!(env["VCToolsInstallDir"], "C:\\vc\\");
        // cmd emits pseudo-variables with an empty name; they are not usable.
        assert!(!env.contains_key(""));
        assert!(!env.contains_key("not an entry"));
    }

    #[test]
    fn reports_a_missing_binary_clearly() {
        let tmp = tempfile::tempdir().unwrap();
        let err = built_binary(tmp.path(), Target::Debug, "x86_64").unwrap_err();
        assert!(err.to_string().contains("template_debug"), "{err}");
    }
}
