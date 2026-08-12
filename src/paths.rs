//! Where configs, engine source and outputs live.
//!
//! Default layout (project-local):
//! - config: `godepot.toml` next to the Godot project
//! - templates: `<project>/export_templates/`
//! - engine: shared cache (`$GODEPOT_CACHE/godot`, platform default)
//!
//! Workspace layout (multi-game):
//! - configs under `<root>/configs/*.toml`
//! - templates under `<root>/out/<name>/`
//! - engine still in the shared cache

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::ProjectConfig;

/// Override for a multi-game workspace root (`configs/`, optional `out/`).
pub const ROOT_ENV: &str = "GODEPOT_ROOT";

/// Override for the shared cache (engine checkout, optional tool venv).
pub const CACHE_ENV: &str = "GODEPOT_CACHE";

/// Config file name discovered next to a Godot project.
pub const LOCAL_CONFIG: &str = "godepot.toml";

/// Default output folder next to a project-local config.
pub const DEFAULT_PROJECT_OUT: &str = "export_templates";

/// Directory whose presence marks a multi-game workspace root.
const WORKSPACE_MARKER: &str = "configs";

/// Resolve an optional multi-game workspace root.
///
/// Precedence: `--root`, then `$GODEPOT_ROOT`, then the nearest ancestor that
/// contains `configs/`. Returns `None` when none of those apply — project-local
/// mode does not need a workspace.
pub fn resolve_workspace(explicit: Option<PathBuf>) -> Result<Option<PathBuf>> {
    if let Some(root) = explicit {
        return Ok(Some(absolute(&root)?));
    }
    if let Some(root) = std::env::var_os(ROOT_ENV).filter(|v| !v.is_empty()) {
        return Ok(Some(absolute(Path::new(&root))?));
    }

    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    for dir in cwd.ancestors() {
        if dir.join(WORKSPACE_MARKER).is_dir() {
            return Ok(Some(absolute(dir)?));
        }
    }
    Ok(None)
}

/// Shared cache directory for the engine source (and optional tool installs).
///
/// Precedence: `--cache`, then `$GODEPOT_CACHE`, then the platform default
/// (`%LOCALAPPDATA%/godepot` on Windows, `~/.cache/godepot` elsewhere).
pub fn resolve_cache(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(cache) = explicit {
        return absolute(&cache);
    }
    if let Some(cache) = std::env::var_os(CACHE_ENV).filter(|v| !v.is_empty()) {
        return absolute(Path::new(&cache));
    }
    absolute(&default_cache_dir()?)
}

fn default_cache_dir() -> Result<PathBuf> {
    if cfg!(windows) {
        if let Some(base) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(base).join("godepot"));
        }
        if let Some(home) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(home)
                .join("AppData")
                .join("Local")
                .join("godepot"));
        }
    } else {
        if let Some(base) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(base).join("godepot"));
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(home).join(".cache").join("godepot"));
        }
    }
    // Last resort: next to the current directory (still absolute).
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    Ok(cwd.join(".godepot-cache"))
}

/// Absolute, lexically normalized path — no symlink resolution, and no `\\?\`
/// prefix on Windows (which confuses the tools we shell out to).
pub fn absolute(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path).with_context(|| format!("cannot resolve path {}", path.display()))
}

pub fn configs_dir(workspace: &Path) -> PathBuf {
    workspace.join(WORKSPACE_MARKER)
}

/// Engine git checkout lives under the shared cache.
pub fn godot_dir(cache: &Path) -> PathBuf {
    cache.join("godot")
}

/// Where finished templates and `build-info.json` go for this config.
///
/// Precedence:
/// 1. `out = "..."` in the TOML (relative to the config file's directory, or absolute)
/// 2. Workspace config under `configs/<name>.toml` → `<workspace>/out/<name>/`
/// 3. Otherwise → `<config_dir>/export_templates/`
pub fn resolve_out_dir(config: &ProjectConfig) -> Result<PathBuf> {
    let config_dir = config
        .path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    if let Some(out) = &config.out {
        let path = Path::new(out);
        if path.is_absolute() {
            return absolute(path);
        }
        return absolute(&config_dir.join(path));
    }

    if config_dir
        .file_name()
        .is_some_and(|name| name == WORKSPACE_MARKER)
        && let Some(workspace) = config_dir.parent()
    {
        return absolute(&workspace.join("out").join(&config.name));
    }

    absolute(&config_dir.join(DEFAULT_PROJECT_OUT))
}

pub fn generated_dir(out_dir: &Path) -> PathBuf {
    out_dir.join(".generated")
}

/// Walk from `start` upward looking for `godepot.toml`.
pub fn find_local_config(start: &Path) -> Result<Option<PathBuf>> {
    for dir in start.ancestors() {
        let candidate = dir.join(LOCAL_CONFIG);
        if candidate.is_file() {
            return Ok(Some(absolute(&candidate)?));
        }
    }
    Ok(None)
}

/// Roots to search for a workspace-local `.venv` with SCons.
pub fn scons_search_roots(
    cache: &Path,
    config: &ProjectConfig,
    workspace: Option<&Path>,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let push = |roots: &mut Vec<PathBuf>, path: PathBuf| {
        if !roots.iter().any(|r| r == &path) {
            roots.push(path);
        }
    };

    push(&mut roots, cache.to_path_buf());
    if let Some(dir) = config.path.parent() {
        push(&mut roots, dir.to_path_buf());
    }
    if let Some(ws) = workspace {
        push(&mut roots, ws.to_path_buf());
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{BuildOptions, GodotSpec};
    use crate::naming::Platform;
    use std::collections::BTreeMap;

    fn cfg(path: &Path, name: &str, out: Option<&str>) -> ProjectConfig {
        ProjectConfig {
            name: name.into(),
            description: String::new(),
            godot: GodotSpec::Exact("4.7.1-stable".into()),
            platforms: vec![Platform::Windows],
            arch: "x86_64".into(),
            build: BuildOptions::default(),
            features: BTreeMap::new(),
            modules: vec!["gdscript".into()],
            path: path.to_path_buf(),
            out: out.map(str::to_string),
        }
    }

    #[test]
    fn workspace_explicit_wins() {
        let tmp = tempfile::tempdir().unwrap();
        let root = resolve_workspace(Some(tmp.path().to_path_buf()))
            .unwrap()
            .unwrap();
        assert_eq!(root, absolute(tmp.path()).unwrap());
    }

    #[test]
    fn project_local_out_defaults_beside_config() {
        let path = Path::new("/games/my_game/godepot.toml");
        let out = resolve_out_dir(&cfg(path, "my_game", None)).unwrap();
        assert_eq!(out, absolute(Path::new("/games/my_game/export_templates")).unwrap());
    }

    #[test]
    fn workspace_config_out_uses_out_name() {
        let path = Path::new("/ws/configs/game.toml");
        let out = resolve_out_dir(&cfg(path, "game", None)).unwrap();
        assert_eq!(out, absolute(Path::new("/ws/out/game")).unwrap());
    }

    #[test]
    fn out_field_is_relative_to_config_dir() {
        let path = Path::new("/games/my_game/godepot.toml");
        let out = resolve_out_dir(&cfg(path, "my_game", Some("build/templates"))).unwrap();
        assert_eq!(
            out,
            absolute(Path::new("/games/my_game/build/templates")).unwrap()
        );
    }

    #[test]
    fn cache_explicit_wins() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = resolve_cache(Some(tmp.path().to_path_buf())).unwrap();
        assert_eq!(cache, absolute(tmp.path()).unwrap());
        assert_eq!(godot_dir(&cache), cache.join("godot"));
    }
}
