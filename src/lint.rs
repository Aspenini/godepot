//! Config lints — the mistakes that compile cleanly and then misbehave at runtime.
//!
//! Stripping is unforgiving in one direction: SCons will happily produce a
//! template with no text server, or with a module whose required dependency was
//! left out, and the result starts up and then draws nothing. Nothing in the
//! build output points at the config. These checks run before the checkout so a
//! warning is the first thing on screen rather than something to find forty
//! minutes later in a running game.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::config::ProjectConfig;

/// Modules the engine silently disables when another module is missing. Mirrors
/// the `env.module_add_dependencies(...)` calls in `modules/*/config.py` that are
/// *not* marked optional — optional ones only cost a feature, these cost the
/// whole module.
const REQUIRED_MODULE_DEPS: &[(&str, &[&str])] = &[
    ("vorbis", &["ogg"]),
    ("theora", &["ogg", "vorbis"]),
    ("ktx", &["basis_universal"]),
    ("msdfgen", &["freetype"]),
];

/// One of these has to be enabled or the template renders no text at all.
const TEXT_SERVERS: &[&str] = &["text_server_adv", "text_server_fb"];

/// Feature keys that look like SCons options but are not. An unknown key in
/// `custom.py` is not an error to SCons — it is read, found to match no declared
/// variable, and dropped, so the flag reads as honoured and does nothing.
const NOT_SCONS_OPTIONS: &[(&str, &str)] = &[
    (
        "openxr",
        "XR is the `openxr` module plus the `disable_xr` option; there is no `openxr` build flag",
    ),
    (
        "navigation",
        "use `disable_navigation_2d` / `disable_navigation_3d`",
    ),
    ("physics", "use `disable_physics_2d` / `disable_physics_3d`"),
    ("modules", "enable modules through `[modules].enabled`"),
];

fn feature(config: &ProjectConfig, key: &str) -> Option<bool> {
    config.features.get(key).copied()
}

/// Everything questionable about this config, in the order it is worth reading.
/// Empty means nothing stood out — not that the config is right.
pub fn warnings(config: &ProjectConfig) -> Vec<String> {
    let mut out = Vec::new();
    let enabled: BTreeSet<&str> = config.modules.iter().map(String::as_str).collect();

    if !TEXT_SERVERS.iter().any(|ts| enabled.contains(ts)) {
        out.push(
            "no text server in [modules].enabled — the template will render no text at all. \
             Add \"text_server_adv\" (full shaping and BiDi, pulls in ICU and HarfBuzz) or \
             \"text_server_fb\" (Latin-only, a fraction of the size)."
                .to_string(),
        );
    }

    if !enabled.contains("freetype") {
        out.push(
            "\"freetype\" is not enabled — the engine's built-in font is a woff2 that FreeType \
             decodes, so a project without its own bitmap font has no font at all."
                .to_string(),
        );
    }

    if !enabled.contains("svg") {
        out.push(
            "\"svg\" is not enabled — the default theme rasterises its control icons from SVG \
             sources at runtime, so every checkbox, arrow and grabber draws blank."
                .to_string(),
        );
    }

    for (module, deps) in REQUIRED_MODULE_DEPS {
        if !enabled.contains(module) {
            continue;
        }
        let missing: Vec<&str> = deps
            .iter()
            .copied()
            .filter(|d| !enabled.contains(d))
            .collect();
        if !missing.is_empty() {
            out.push(format!(
                "module \"{module}\" requires {} — the engine will disable \"{module}\" instead \
                 of failing the build.",
                missing
                    .iter()
                    .map(|d| format!("\"{d}\""))
                    .collect::<Vec<_>>()
                    .join(" and ")
            ));
        }
    }

    // A RenderingDevice driver compiles the engine's own shaders from GLSL at
    // run time, which is what the glslang module is for.
    let rd_driver = ["vulkan", "d3d12", "metal"]
        .iter()
        .any(|k| feature(config, k).unwrap_or(false));
    if rd_driver && !enabled.contains("glslang") {
        out.push(
            "a RenderingDevice driver (vulkan/d3d12/metal) is enabled but \"glslang\" is not in \
             [modules].enabled — the engine compiles its own shaders from GLSL at runtime and \
             cannot start without it."
                .to_string(),
        );
    }
    if !rd_driver && enabled.contains("glslang") {
        out.push(
            "\"glslang\" is in [modules].enabled but no RenderingDevice driver is — the engine \
             will skip the module anyway; drop it from the allowlist."
                .to_string(),
        );
    }

    // use_volk defaults to yes upstream. Turning it off while Vulkan is on links
    // the loader directly, and the binary then refuses to start where it is absent.
    if feature(config, "vulkan").unwrap_or(false) && !feature(config, "use_volk").unwrap_or(true) {
        out.push(
            "vulkan = true with use_volk = false links the Vulkan loader directly instead of \
             loading it on demand; the template will not start on a machine without it. Set \
             use_volk = true."
                .to_string(),
        );
    }

    if !rd_driver && !feature(config, "opengl3").unwrap_or(true) {
        out.push(
            "no rendering driver is enabled — with vulkan and opengl3 both off the template has \
             nothing to draw with."
                .to_string(),
        );
    }

    for (key, hint) in NOT_SCONS_OPTIONS {
        if config.features.contains_key(*key) {
            out.push(format!(
                "[features].{key} is not a SCons build option; it is read and dropped, so it \
                 reads as honoured and does nothing — {hint}."
            ));
        }
    }

    out
}

/// Print the lints to stderr. Returns how many there were.
pub fn report(config: &ProjectConfig) -> usize {
    let warnings = warnings(config);
    for warning in &warnings {
        // Continuation lines line up under the first, so a long remedy stays readable.
        eprintln!("warning: {}", warning.replace('\n', "\n         "));
    }
    warnings.len()
}

/// Reject module names the engine does not have.
///
/// A typo here is otherwise invisible: `module_<typo>_enabled = "yes"` is an
/// unknown SCons variable, silently dropped, and the module it was meant to name
/// stays compiled out. Checked against the engine actually checked out, so it
/// tracks renames (`minimp3` became `mp3`) instead of a list that goes stale.
pub fn check_modules_exist(config: &ProjectConfig, source: &Path) -> Result<()> {
    let available = engine_modules(source)?;

    let unknown: Vec<&String> = config
        .modules
        .iter()
        .filter(|m| !available.contains(m.as_str()))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }

    let mut message = String::new();
    for module in &unknown {
        message.push_str(&format!("\n  {module:?} is not a module in this engine"));
        if let Some(near) = closest(module, &available) {
            message.push_str(&format!(" (did you mean {near:?}?)"));
        }
    }
    message.push_str(&format!(
        "\n\nAvailable modules:\n  {}",
        available.iter().cloned().collect::<Vec<_>>().join(" ")
    ));
    bail!("{}: unknown module names{message}", config.path.display());
}

/// Directory names under `modules/`, which is exactly what SCons detects.
fn engine_modules(source: &Path) -> Result<BTreeSet<String>> {
    let dir = source.join("modules");
    let entries = std::fs::read_dir(&dir)
        .with_context(|| format!("cannot read the engine's modules at {}", dir.display()))?;

    let mut found = BTreeSet::new();
    for entry in entries.flatten() {
        // A module is a directory holding a config.py; nothing else counts.
        if entry.path().join("config.py").is_file() {
            found.insert(entry.file_name().to_string_lossy().into_owned());
        }
    }
    if found.is_empty() {
        bail!(
            "no modules found under {} — is this a Godot checkout?",
            dir.display()
        );
    }
    Ok(found)
}

/// Nearest name worth suggesting: a typo's distance away, or one name wholly
/// inside the other — which is what a rename looks like (`minimp3` -> `mp3`).
fn closest<'a>(needle: &str, haystack: &'a BTreeSet<String>) -> Option<&'a str> {
    const MAX_TYPO: usize = 3;
    const MIN_OVERLAP: usize = 3;

    haystack
        .iter()
        .map(|candidate| (edit_distance(needle, candidate), candidate.as_str()))
        .filter(|(distance, candidate)| {
            *distance <= MAX_TYPO
                || (candidate.len() >= MIN_OVERLAP
                    && (needle.contains(candidate) || candidate.contains(needle)))
        })
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, candidate)| candidate)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b_chars.len()).collect();
    let mut current = vec![0usize; b_chars.len() + 1];

    for (i, a_char) in a.chars().enumerate() {
        current[0] = i + 1;
        for (j, b_char) in b_chars.iter().enumerate() {
            let substitution = previous[j] + usize::from(a_char != *b_char);
            current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b_chars.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load_config;
    use std::path::PathBuf;

    fn config(body: &str) -> ProjectConfig {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("game.toml");
        std::fs::write(&path, format!("godot = \"4.7.1-stable\"\n{body}")).unwrap();
        load_config(&path).unwrap()
    }

    /// The allowlist a 2D desktop game actually needs; lints should be quiet on it.
    const SANE: &str = r#"
[features]
vulkan = false
[modules]
enabled = ["gdscript", "godot_physics_2d", "text_server_fb", "freetype", "svg", "regex"]
"#;

    #[test]
    fn a_workable_allowlist_is_quiet() {
        assert_eq!(warnings(&config(SANE)), Vec::<String>::new());
    }

    #[test]
    fn a_missing_text_server_is_called_out() {
        let cfg = config("[modules]\nenabled = [\"gdscript\", \"freetype\", \"svg\"]\n");
        let found = warnings(&cfg);
        assert!(
            found.iter().any(|w| w.contains("no text server")),
            "{found:?}"
        );
    }

    #[test]
    fn the_pieces_the_default_theme_needs_are_called_out() {
        let cfg = config("[modules]\nenabled = [\"gdscript\", \"text_server_fb\"]\n");
        let found = warnings(&cfg);
        assert!(found.iter().any(|w| w.contains("freetype")), "{found:?}");
        assert!(found.iter().any(|w| w.contains("svg")), "{found:?}");
    }

    #[test]
    fn a_module_missing_a_required_dependency_is_called_out() {
        let cfg = config(&format!("{SANE}\n"));
        assert!(warnings(&cfg).is_empty());

        let cfg = config(
            "[features]\nvulkan = false\n[modules]\n\
             enabled = [\"gdscript\", \"text_server_fb\", \"freetype\", \"svg\", \"vorbis\"]\n",
        );
        let found = warnings(&cfg);
        assert!(
            found
                .iter()
                .any(|w| w.contains("\"vorbis\" requires \"ogg\"")),
            "{found:?}"
        );
    }

    #[test]
    fn vulkan_without_glslang_is_called_out() {
        let cfg = config(
            "[features]\nvulkan = true\n[modules]\n\
             enabled = [\"gdscript\", \"text_server_fb\", \"freetype\", \"svg\"]\n",
        );
        let found = warnings(&cfg);
        assert!(found.iter().any(|w| w.contains("glslang")), "{found:?}");
    }

    #[test]
    fn glslang_without_a_rendering_device_driver_is_called_out() {
        let cfg = config(
            "[features]\nvulkan = false\n[modules]\n\
             enabled = [\"gdscript\", \"text_server_fb\", \"freetype\", \"svg\", \"glslang\"]\n",
        );
        let found = warnings(&cfg);
        assert!(
            found.iter().any(|w| w.contains("skip the module")),
            "{found:?}"
        );
    }

    #[test]
    fn vulkan_without_volk_is_called_out() {
        let cfg = config(
            "[features]\nvulkan = true\nuse_volk = false\n[modules]\n\
             enabled = [\"gdscript\", \"text_server_fb\", \"freetype\", \"svg\", \"glslang\"]\n",
        );
        let found = warnings(&cfg);
        assert!(found.iter().any(|w| w.contains("use_volk")), "{found:?}");
    }

    #[test]
    fn losing_every_rendering_driver_is_called_out() {
        let cfg = config(
            "[features]\nvulkan = false\nopengl3 = false\n[modules]\n\
             enabled = [\"gdscript\", \"text_server_fb\", \"freetype\", \"svg\"]\n",
        );
        let found = warnings(&cfg);
        assert!(
            found.iter().any(|w| w.contains("no rendering driver")),
            "{found:?}"
        );
    }

    #[test]
    fn a_feature_key_that_is_not_a_scons_option_is_called_out() {
        let cfg = config(&SANE.replace("[features]", "[features]\nopenxr = false"));
        let found = warnings(&cfg);
        assert!(found.iter().any(|w| w.contains("openxr")), "{found:?}");
    }

    /// The tool's own defaults must not trip its own lints.
    #[test]
    fn the_default_feature_set_is_clean() {
        let cfg = config(SANE);
        for (key, _) in crate::config::DEFAULT_FEATURES {
            assert!(
                !NOT_SCONS_OPTIONS.iter().any(|(bad, _)| bad == key),
                "{key} is a default but not a real SCons option"
            );
        }
        assert!(warnings(&cfg).is_empty());
    }

    fn engine(modules: &[&str]) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        for module in modules {
            let dir = root.join("modules").join(module);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("config.py"), "").unwrap();
        }
        (tmp, root)
    }

    #[test]
    fn known_modules_pass() {
        let (_tmp, root) = engine(&[
            "gdscript",
            "godot_physics_2d",
            "text_server_fb",
            "freetype",
            "svg",
            "regex",
        ]);
        check_modules_exist(&config(SANE), &root).unwrap();
    }

    #[test]
    fn an_unknown_module_is_an_error_that_suggests_the_real_name() {
        let (_tmp, root) = engine(&["mp3", "gdscript"]);
        let cfg = config("[modules]\nenabled = [\"minimp3\"]\n");
        let err = check_modules_exist(&cfg, &root).unwrap_err().to_string();
        assert!(err.contains("\"minimp3\" is not a module"), "{err}");
        assert!(err.contains("did you mean \"mp3\""), "{err}");
        assert!(err.contains("Available modules:"), "{err}");
    }

    #[test]
    fn a_directory_without_a_config_py_is_not_a_module() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("modules").join("__pycache__")).unwrap();
        std::fs::create_dir_all(tmp.path().join("modules").join("gdscript")).unwrap();
        std::fs::write(
            tmp.path()
                .join("modules")
                .join("gdscript")
                .join("config.py"),
            "",
        )
        .unwrap();

        let found = engine_modules(tmp.path()).unwrap();
        assert!(found.contains("gdscript"));
        assert!(!found.contains("__pycache__"));
    }

    #[test]
    fn a_source_tree_that_is_not_godot_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(engine_modules(tmp.path()).is_err());
    }

    #[test]
    fn wildly_wrong_names_get_no_suggestion() {
        let modules: BTreeSet<String> = ["gdscript", "mp3"].into_iter().map(String::from).collect();
        assert_eq!(closest("mp4", &modules), Some("mp3"));
        assert_eq!(closest("completely_unrelated", &modules), None);
    }
}
