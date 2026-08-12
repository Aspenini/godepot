//! Linux templates, built with GCC either natively or inside WSL.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::naming::Target;
use crate::platform::find_built_binary;
use crate::runner::{Invocation, Runner};

/// Check for a C++ compiler before starting a build that would fail minutes in.
pub fn check_toolchain(runner: Runner) -> Result<()> {
    let found = match runner {
        Runner::Local => which::which("g++").is_ok() || which::which("clang++").is_ok(),
        Runner::Wsl => runner
            .capture(&Invocation::new("sh").args(["-c", "command -v g++ || command -v clang++"]))?
            .is_some_and(|s| !s.trim().is_empty()),
    };

    if found {
        return Ok(());
    }

    let prefix = match runner {
        Runner::Wsl => "no C++ compiler inside WSL",
        Runner::Local => "no C++ compiler found",
    };
    bail!(
        "{prefix}. Install the build dependencies:\n  \
         Debian/Ubuntu: sudo apt install -y build-essential scons pkg-config libx11-dev \
         libxcursor-dev libxinerama-dev libgl1-mesa-dev libxi-dev libxrandr-dev libxext-dev \
         libwayland-dev libasound2-dev libpulse-dev yasm\n  \
         Arch: sudo pacman -S --needed base-devel scons pkgconf libx11 libxcursor libxinerama \
         libxi libxrandr libxext mesa wayland alsa-lib libpulse yasm"
    )
}

/// Locate the freshly built Linux template.
pub fn built_binary(bin_dir: &Path, target: Target, arch: &str) -> Result<PathBuf> {
    let scons_target = target.scons_target();
    let exact = format!("godot.linuxbsd.{scons_target}.{arch}");
    find_built_binary(
        bin_dir,
        &exact,
        |name| {
            name.contains("linuxbsd")
                && name.contains(scons_target)
                && name.ends_with(arch)
                // Shared objects and intermediates share the naming prefix.
                && !name.ends_with(".so")
                && !name.ends_with(".o")
                && !name.ends_with(".os")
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
            "godot.linuxbsd.template_release.x86_64",
            "godot.linuxbsd.template_debug.x86_64",
        ] {
            std::fs::write(tmp.path().join(name), b"x").unwrap();
        }

        let found = built_binary(tmp.path(), Target::Release, "x86_64").unwrap();
        assert!(found.ends_with("godot.linuxbsd.template_release.x86_64"));
    }

    #[test]
    fn ignores_intermediates_with_the_same_prefix() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path()
                .join("godot.linuxbsd.template_release.dev.x86_64.so"),
            b"x",
        )
        .unwrap();

        assert!(built_binary(tmp.path(), Target::Release, "x86_64").is_err());
    }
}
