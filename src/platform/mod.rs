//! Per-platform toolchain setup and template builds.

pub mod linux;
pub mod scons;
pub mod windows;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::naming::Target;

/// Locate the binary SCons just produced in `godot/bin`.
///
/// The exact name depends on the engine version and enabled options, so we
/// try the canonical name first and fall back to a filtered scan.
pub fn find_built_binary(
    bin_dir: &Path,
    exact_name: &str,
    matches: impl Fn(&str) -> bool,
    target: Target,
) -> Result<PathBuf> {
    let exact = bin_dir.join(exact_name);
    if exact.is_file() {
        return Ok(exact);
    }

    let entries = std::fs::read_dir(bin_dir)
        .with_context(|| format!("no build output directory at {}", bin_dir.display()))?;

    let mut names: Vec<String> = Vec::new();
    let mut candidates: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        // The console wrapper is a separate, tiny launcher — never the template.
        if matches(&name.to_ascii_lowercase()) && !name.to_ascii_lowercase().contains("console") {
            candidates.push(path);
        }
        names.push(name);
    }

    candidates.sort();
    if let Some(found) = candidates.into_iter().next() {
        return Ok(found);
    }

    names.sort();
    bail!(
        "scons reported success but no {target} template was found in {}.\n\
         Expected {exact_name}; directory contains: {}",
        bin_dir.display(),
        if names.is_empty() {
            "(empty)".to_string()
        } else {
            names.join(", ")
        }
    );
}

/// Copy a built template to its canonical output path.
pub fn install(built: &Path, dest: &Path) -> Result<u64> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    std::fs::copy(built, dest)
        .with_context(|| format!("cannot copy {} to {}", built.display(), dest.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(dest)?.permissions();
        perms.set_mode(perms.mode() | 0o111);
        std::fs::set_permissions(dest, perms)?;
    }

    Ok(std::fs::metadata(dest)?.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_the_exact_name() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("godot.linuxbsd.template_release.x86_64"),
            b"x",
        )
        .unwrap();
        std::fs::write(
            tmp.path()
                .join("godot.linuxbsd.template_release.x86_64.other"),
            b"x",
        )
        .unwrap();

        let found = find_built_binary(
            tmp.path(),
            "godot.linuxbsd.template_release.x86_64",
            |_| true,
            Target::Release,
        )
        .unwrap();
        assert!(found.ends_with("godot.linuxbsd.template_release.x86_64"));
    }

    #[test]
    fn falls_back_to_a_pattern_and_skips_console_wrappers() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path()
                .join("godot.windows.template_release.x86_64.console.exe"),
            b"x",
        )
        .unwrap();
        std::fs::write(
            tmp.path()
                .join("godot.windows.template_release.dev.x86_64.exe"),
            b"x",
        )
        .unwrap();

        let found = find_built_binary(
            tmp.path(),
            "godot.windows.template_release.x86_64.exe",
            |name| {
                name.contains("windows")
                    && name.contains("template_release")
                    && name.ends_with(".exe")
            },
            Target::Release,
        )
        .unwrap();
        assert!(!found.to_string_lossy().contains("console"));
    }

    #[test]
    fn missing_output_lists_what_was_there() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("something_else"), b"x").unwrap();

        let err = find_built_binary(tmp.path(), "godot.x", |_| false, Target::Debug).unwrap_err();
        assert!(err.to_string().contains("something_else"), "{err}");
    }

    #[test]
    fn install_creates_destination_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("built");
        std::fs::write(&src, b"binary").unwrap();

        let dest = tmp.path().join("out/game/windows_release_x86_64.exe");
        assert_eq!(install(&src, &dest).unwrap(), 6);
        assert!(dest.is_file());
    }
}
