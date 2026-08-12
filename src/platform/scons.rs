//! Finding SCons and invoking it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::config::ProjectConfig;
use crate::naming::{Platform, Target};
use crate::runner::{Invocation, Runner, run_checked};

/// How to invoke SCons: a program plus any leading arguments
/// (`scons`, or `python3 -m SCons`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scons {
    pub program: String,
    pub prefix_args: Vec<String>,
}

impl Scons {
    fn program(program: impl Into<String>) -> Self {
        Scons {
            program: program.into(),
            prefix_args: Vec::new(),
        }
    }

    fn module(python: &str) -> Self {
        Scons {
            program: python.to_string(),
            prefix_args: vec!["-m".into(), "SCons".into()],
        }
    }

    pub fn describe(&self) -> String {
        std::iter::once(self.program.clone())
            .chain(self.prefix_args.iter().cloned())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Locate SCons for the given runner.
///
/// Order: `scons` on PATH, then `.venv` under each search root (cache, project,
/// workspace), then `python -m SCons`.
pub fn find(runner: Runner, roots: &[&Path]) -> Result<Scons> {
    match runner {
        Runner::Local => find_local(roots),
        Runner::Wsl => find_wsl(roots),
    }
}

fn find_local(roots: &[&Path]) -> Result<Scons> {
    if which::which("scons").is_ok() {
        return Ok(Scons::program("scons"));
    }

    for root in roots {
        for candidate in venv_candidates(root, cfg!(windows)) {
            if candidate.is_file() {
                return Ok(Scons::program(candidate.display().to_string()));
            }
        }
    }

    for python in ["python3", "python"] {
        if which::which(python).is_ok() && python_has_scons(Runner::Local, python) {
            return Ok(Scons::module(python));
        }
    }

    bail!(missing_scons_message(Runner::Local));
}

/// Entry points inside a local `.venv`.
///
/// These are per-OS and must not be mixed: a `.venv/bin/scons` left behind by a
/// WSL build is a shell script with a Linux shebang, so a Windows host that
/// picked it up would fail to launch it.
fn venv_candidates(root: &Path, windows: bool) -> Vec<PathBuf> {
    let venv = root.join(".venv");
    if windows {
        vec![
            venv.join("Scripts").join("scons.exe"),
            venv.join("Scripts").join("scons.bat"),
        ]
    } else {
        vec![venv.join("bin").join("scons")]
    }
}

fn find_wsl(roots: &[&Path]) -> Result<Scons> {
    let has = |program: &str| -> bool {
        Runner::Wsl
            .capture(&Invocation::new("command").args(["-v", program]))
            .ok()
            .flatten()
            .is_some_and(|s| !s.trim().is_empty())
    };

    if has("scons") {
        return Ok(Scons::program("scons"));
    }

    // WSL sees the Windows filesystem over /mnt, so a Linux venv there works.
    for root in roots {
        for candidate in venv_candidates(root, false) {
            if candidate.is_file() {
                return Ok(Scons::program(Runner::Wsl.path(&candidate)));
            }
        }
    }

    for python in ["python3", "python"] {
        if has(python) && python_has_scons(Runner::Wsl, python) {
            return Ok(Scons::module(python));
        }
    }

    bail!(missing_scons_message_wsl(&wsl_install_hint(&has)));
}

/// The install line for whichever package manager the WSL distro actually has.
///
/// Naming the wrong one is worse than naming none: `apt install scons` on Arch
/// looks like an instruction and fails, and the reader is left guessing whether
/// the tool or the distro is wrong.
fn wsl_install_hint(has: &impl Fn(&str) -> bool) -> String {
    const MANAGERS: &[(&str, &str)] = &[
        ("pacman", "sudo pacman -S --needed scons"),
        ("apt-get", "sudo apt install -y scons"),
        ("dnf", "sudo dnf install -y scons"),
        ("zypper", "sudo zypper install -y scons"),
        ("apk", "sudo apk add scons"),
    ];

    match MANAGERS.iter().find(|(program, _)| has(program)) {
        Some((_, command)) => format!("wsl -e {command}"),
        // No manager recognised: pip is the one route that does not depend on one.
        None => "wsl -e python3 -m pip install --user scons".to_string(),
    }
}

fn python_has_scons(runner: Runner, python: &str) -> bool {
    runner
        .capture(&Invocation::new(python).args(["-c", "import SCons"]))
        .ok()
        .flatten()
        .is_some()
}

fn missing_scons_message(runner: Runner) -> String {
    match runner {
        Runner::Local if cfg!(windows) => "scons not found. Install it with:\n  \
             pip install scons\n\
             (or place it in .venv/Scripts/ under the project, cache, or workspace)"
            .to_string(),
        Runner::Local => "scons not found. Install it with your package manager \
             (apt install scons / pacman -S scons) or:\n  pip install --user scons"
            .to_string(),
        // The WSL remedy depends on the distro; see missing_scons_message_wsl.
        Runner::Wsl => missing_scons_message_wsl("wsl -e sudo apt install -y scons"),
    }
}

fn missing_scons_message_wsl(install: &str) -> String {
    format!(
        "scons not found inside WSL. Install it there:\n  \
         {install}\n\
         See the README for the full Linux dependency list."
    )
}

/// Flags passed on the SCons command line rather than through `custom.py`.
///
/// Godot validates a few platform options before it reads the profile, so they
/// have to be present as arguments too.
fn command_line_overrides(platform: Platform) -> &'static [&'static str] {
    match platform {
        Platform::Windows => &["d3d12=no", "accesskit=no", "angle=no"],
        Platform::Linux => &["accesskit=no"],
    }
}

/// Compile one template. `profile` is the generated `custom.py`.
#[allow(clippy::too_many_arguments)]
pub fn build(
    runner: Runner,
    scons: &Scons,
    source: &Path,
    profile: &Path,
    config: &ProjectConfig,
    platform: Platform,
    target: Target,
    jobs: u32,
    env: BTreeMap<String, String>,
) -> Result<()> {
    let mut invocation = Invocation::new(&scons.program)
        .args(scons.prefix_args.clone())
        .args([
            format!("platform={}", platform.scons_platform()),
            format!("target={}", target.scons_target()),
            format!("arch={}", config.arch),
            format!("profile={}", runner.path(profile)),
        ])
        .args(command_line_overrides(platform).iter().copied())
        .cwd(source)
        .envs(env);

    if jobs > 0 {
        invocation = invocation.arg(format!("-j{jobs}"));
    }

    run_checked(
        runner,
        &invocation,
        &format!("scons failed for {platform} {target}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wsl_remedy_matches_the_distro_that_is_actually_there() {
        let arch = wsl_install_hint(&|program: &str| program == "pacman");
        assert_eq!(arch, "wsl -e sudo pacman -S --needed scons");

        let debian = wsl_install_hint(&|program: &str| program == "apt-get");
        assert_eq!(debian, "wsl -e sudo apt install -y scons");

        // Nothing recognised still has to leave a route that works.
        let unknown = wsl_install_hint(&|_: &str| false);
        assert!(unknown.contains("pip install"), "{unknown}");
    }

    #[test]
    fn describes_both_invocation_styles() {
        assert_eq!(Scons::program("scons").describe(), "scons");
        assert_eq!(Scons::module("python3").describe(), "python3 -m SCons");
    }

    #[test]
    fn venv_lookup_never_crosses_operating_systems() {
        let root = Path::new("/w");
        let windows = venv_candidates(root, true);
        let unix = venv_candidates(root, false);

        // A .venv/bin/scons left behind by a WSL build has a Linux shebang and
        // cannot be launched by a Windows host.
        assert!(
            windows
                .iter()
                .all(|p| p.ends_with("scons.exe") || p.ends_with("scons.bat"))
        );
        assert!(windows.iter().all(|p| !p.to_string_lossy().contains("bin")));
        assert_eq!(unix, vec![root.join(".venv").join("bin").join("scons")]);
    }

    #[test]
    fn windows_needs_the_pre_profile_overrides() {
        // Godot reads these before custom.py, so they must be CLI arguments.
        assert!(command_line_overrides(Platform::Windows).contains(&"d3d12=no"));
        assert!(command_line_overrides(Platform::Linux).contains(&"accesskit=no"));
    }
}
