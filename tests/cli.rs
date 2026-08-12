//! End-to-end checks against the built binary.
//!
//! These stay offline: every config here pins an exact Godot tag, which
//! resolves without touching the network.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_godepot");

const GAME_TOML: &str = r#"
name = "game"
description = "Test fixture"
godot = "4.7.1-stable"
platforms = ["windows", "linux"]

[build]
optimize = "size"
lto = "thin"
targets = ["release"]

[features]
disable_3d = true
vulkan = false

[modules]
enabled = ["gdscript", "zip"]
"#;

/// A multi-game workspace with `configs/game.toml`.
fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let configs = tmp.path().join("configs");
    std::fs::create_dir_all(&configs).unwrap();
    std::fs::write(configs.join("game.toml"), GAME_TOML).unwrap();
    std::fs::write(configs.join("example.toml"), GAME_TOML).unwrap();
    tmp
}

/// A Godot-style project with `godepot.toml` in the root.
fn project() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    // Parent dir name is not [a-z0-9_]+ for temp dirs; set name in the TOML.
    std::fs::write(tmp.path().join("godepot.toml"), GAME_TOML).unwrap();
    std::fs::write(tmp.path().join("project.godot"), "; fake\n").unwrap();
    tmp
}

fn run_ws(root: &Path, cache: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .arg("--root")
        .arg(root)
        .arg("--cache")
        .arg(cache)
        .args(args)
        .env_remove("GODEPOT_ROOT")
        .env_remove("GODEPOT_CACHE")
        .output()
        .expect("cannot run godepot")
}

fn run_project(project: &Path, cache: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .arg("--cache")
        .arg(cache)
        .args(args)
        .current_dir(project)
        .env_remove("GODEPOT_ROOT")
        .env_remove("GODEPOT_CACHE")
        .output()
        .expect("cannot run godepot")
}

fn fresh_cache() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().to_path_buf();
    (tmp, path)
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn list_shows_workspace_projects_but_not_the_example() {
    let ws = workspace();
    let (_c, cache) = fresh_cache();
    let out = run_ws(ws.path(), &cache, &["list"]);

    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("game"), "{text}");
    assert!(text.contains("4.7.1-stable"), "{text}");
    assert!(!text.contains("example"), "{text}");
}

#[test]
fn list_is_friendly_when_there_is_nothing_to_list() {
    let empty = tempfile::tempdir().unwrap();
    let (_c, cache) = fresh_cache();
    let out = Command::new(BIN)
        .arg("--cache")
        .arg(&cache)
        .arg("list")
        .current_dir(empty.path())
        .env_remove("GODEPOT_ROOT")
        .env_remove("GODEPOT_CACHE")
        .output()
        .unwrap();

    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("godepot.toml"), "{}", stdout(&out));
}

#[test]
fn plan_reports_the_config_and_the_profile() {
    let ws = workspace();
    let (_c, cache) = fresh_cache();
    let out = run_ws(ws.path(), &cache, &["plan", "game"]);

    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("godot:       4.7.1-stable"), "{text}");
    assert!(text.contains("optimize=size lto=thin"), "{text}");
    assert!(
        text.contains("modules_enabled_by_default = \"no\""),
        "{text}"
    );
    assert!(text.contains("module_gdscript_enabled = \"yes\""), "{text}");
    assert!(text.contains(&format!("engine:      {}", cache.join("godot").display())) || text.contains("engine:"), "{text}");
}

#[test]
fn project_local_plan_and_profile_use_export_templates() {
    let proj = project();
    let (_c, cache) = fresh_cache();
    let out = run_project(proj.path(), &cache, &["plan"]);

    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("game"), "{text}");
    assert!(
        text.contains("export_templates") || text.contains("output:"),
        "{text}"
    );

    let out = run_project(proj.path(), &cache, &["profile"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let dest = proj.path().join("export_templates/.generated/custom.py");
    assert!(dest.is_file(), "{}", stdout(&out));
}

#[test]
fn godot_override_beats_the_config() {
    let ws = workspace();
    let (_c, cache) = fresh_cache();
    let out = run_ws(ws.path(), &cache, &["plan", "game", "--godot", "4.6.2-stable"]);

    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("4.6.2-stable"));
}

#[test]
fn profile_writes_to_the_default_workspace_location() {
    let ws = workspace();
    let (_c, cache) = fresh_cache();
    let out = run_ws(ws.path(), &cache, &["profile", "game"]);

    assert!(out.status.success(), "{}", stderr(&out));
    let dest = ws.path().join("out/game/.generated/custom.py");
    assert!(dest.is_file(), "{}", stdout(&out));

    let text = std::fs::read_to_string(&dest).unwrap();
    assert!(text.contains("module_zip_enabled = \"yes\""));
    assert!(!text.contains("module_mono_enabled"));
}

#[test]
fn profile_honours_an_explicit_output_path() {
    let ws = workspace();
    let (_c, cache) = fresh_cache();
    let dest = ws.path().join("elsewhere/custom.py");
    let out = run_ws(
        ws.path(),
        &cache,
        &["profile", "game", "-o", &dest.to_string_lossy()],
    );

    assert!(out.status.success(), "{}", stderr(&out));
    assert!(dest.is_file());
}

#[test]
fn dry_run_plans_every_platform_without_compiling() {
    let ws = workspace();
    let (_c, cache) = fresh_cache();
    let out = run_ws(
        ws.path(),
        &cache,
        &[
            "build",
            "game",
            "--platforms",
            "windows,linux",
            "--via-wsl",
            "--dry-run",
        ],
    );

    // Windows can reach linux through WSL; a Linux host cannot build Windows,
    // so only assert on the half that holds everywhere.
    let text = stdout(&out) + &stderr(&out);
    if cfg!(windows) {
        assert!(out.status.success(), "{text}");
        assert!(text.contains("windows_release_x86_64.exe"), "{text}");
        assert!(text.contains("linux_release.x86_64"), "{text}");
        assert!(
            text.contains("via  wsl") || text.contains("via wsl  "),
            "{text}"
        );
    } else {
        assert!(!out.status.success(), "{text}");
        assert!(text.contains("MSVC"), "{text}");
    }
    assert!(
        !cache.join("godot").exists(),
        "dry run must not clone into the cache"
    );
    assert!(!ws.path().join("godot").exists(), "must not clone into workspace");
}

#[test]
fn dry_run_never_writes_the_profile() {
    let ws = workspace();
    let (_c, cache) = fresh_cache();
    let host = if cfg!(windows) { "windows" } else { "linux" };
    let out = run_ws(
        ws.path(),
        &cache,
        &["build", "game", "--platforms", host, "--dry-run"],
    );

    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!ws.path().join("out/game/.generated/custom.py").exists());
}

#[test]
fn a_platform_outside_the_config_is_rejected() {
    let ws = tempfile::tempdir().unwrap();
    let configs = ws.path().join("configs");
    std::fs::create_dir_all(&configs).unwrap();
    std::fs::write(
        configs.join("winonly.toml"),
        "name = \"winonly\"\ngodot = \"4.7.1-stable\"\nplatforms = [\"windows\"]\n\
         [modules]\nenabled = [\"gdscript\"]\n",
    )
    .unwrap();
    let (_c, cache) = fresh_cache();

    let out = run_ws(
        ws.path(),
        &cache,
        &["build", "winonly", "--platforms", "linux", "--dry-run"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("not listed"), "{}", stderr(&out));
}

#[test]
fn a_missing_config_exits_with_the_config_error_code() {
    let ws = workspace();
    let (_c, cache) = fresh_cache();
    let out = run_ws(ws.path(), &cache, &["plan", "nope"]);

    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("config not found"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn an_invalid_config_names_the_offending_key() {
    let ws = tempfile::tempdir().unwrap();
    let configs = ws.path().join("configs");
    std::fs::create_dir_all(&configs).unwrap();
    std::fs::write(
        configs.join("broken.toml"),
        "name = \"broken\"\ngodot = \"4.7.1-stable\"\nplatfroms = [\"windows\"]\n\
         [modules]\nenabled = [\"gdscript\"]\n",
    )
    .unwrap();
    let (_c, cache) = fresh_cache();

    let out = run_ws(ws.path(), &cache, &["plan", "broken"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("platfroms"), "{}", stderr(&out));
}

#[test]
fn the_root_can_be_discovered_from_a_subdirectory() {
    let ws = workspace();
    let nested = ws.path().join("a/b");
    std::fs::create_dir_all(&nested).unwrap();
    let (_c, cache) = fresh_cache();

    let out = Command::new(BIN)
        .arg("--cache")
        .arg(&cache)
        .arg("list")
        .current_dir(&nested)
        .env_remove("GODEPOT_ROOT")
        .env_remove("GODEPOT_CACHE")
        .output()
        .unwrap();

    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("game"), "{}", stdout(&out));
}

#[test]
fn the_root_env_var_is_honoured() {
    let ws = workspace();
    let (_c, cache) = fresh_cache();
    let out = Command::new(BIN)
        .arg("--cache")
        .arg(&cache)
        .arg("list")
        .env("GODEPOT_ROOT", ws.path())
        .env_remove("GODEPOT_CACHE")
        .output()
        .unwrap();

    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("game"));
}

#[test]
fn help_and_version_work() {
    let ws = workspace();
    let (_c, cache) = fresh_cache();
    assert!(run_ws(ws.path(), &cache, &["--help"]).status.success());
    assert!(run_ws(ws.path(), &cache, &["--version"]).status.success());
    assert!(run_ws(ws.path(), &cache, &["build", "--help"]).status.success());
}
