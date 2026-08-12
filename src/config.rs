//! Project configs: `godepot.toml` next to a game, or `configs/*.toml` in a workspace.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::Deserialize;
use serde::de::{self, Deserializer, Visitor};

use crate::naming::{Platform, Target};
use crate::paths::{self, configs_dir};

/// Anything wrong with a config file. Surfaced as exit code 2.
#[derive(Debug)]
pub struct ConfigError(String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

impl ConfigError {
    fn new(msg: impl Into<String>) -> Self {
        ConfigError(msg.into())
    }
}

type Result<T> = std::result::Result<T, ConfigError>;

/// Feature flags emitted into `custom.py`, with the defaults this tool assumes
/// (a stripped 2D desktop template). A config may override any of these and add
/// further SCons boolean options of its own.
pub const DEFAULT_FEATURES: &[(&str, bool)] = &[
    ("disable_3d", true),
    ("deprecated", false),
    ("vulkan", false),
    ("use_volk", false),
    ("d3d12", false),
    ("accesskit", false),
    ("angle", false),
    // No `openxr` flag here on purpose: XR is a module plus `disable_xr`, and an
    // `openxr = "no"` line is an unknown SCons variable that reads as honoured
    // and does nothing. `graphite` is real — text_server_adv declares it.
    ("graphite", false),
    ("disable_navigation_2d", true),
    ("disable_navigation_3d", true),
    ("disable_xr", true),
];

pub const ARCH_X86_64: &str = "x86_64";

/// How the config asks for a Godot version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GodotSpec {
    /// Highest `*-stable` tag on the remote.
    Latest,
    /// Highest `<major>.<minor>.*-stable` tag on the remote.
    MinorLine { major: u32, minor: u32 },
    /// An exact git tag, used verbatim.
    Exact(String),
}

impl fmt::Display for GodotSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GodotSpec::Latest => f.write_str("latest"),
            GodotSpec::MinorLine { major, minor } => write!(f, "{major}.{minor}"),
            GodotSpec::Exact(tag) => f.write_str(tag),
        }
    }
}

impl FromStr for GodotSpec {
    type Err = ConfigError;

    fn from_str(s: &str) -> Result<Self> {
        let s = s.trim();
        if s.eq_ignore_ascii_case("latest") {
            return Ok(GodotSpec::Latest);
        }
        if let Some((major, minor)) = s.split_once('.')
            && !minor.is_empty()
            && let (Ok(major), Ok(minor)) = (major.parse::<u32>(), minor.parse::<u32>())
        {
            return Ok(GodotSpec::MinorLine { major, minor });
        }
        if is_tag_like(s) {
            return Ok(GodotSpec::Exact(s.to_string()));
        }
        Err(ConfigError::new(format!(
            "godot must be an exact tag (e.g. '4.7.1-stable'), a minor line ('4.7'), \
             or 'latest'; got {s:?}"
        )))
    }
}

/// `<major>.<minor>[.<patch>][-suffix]`, the shape of every Godot release tag.
fn is_tag_like(s: &str) -> bool {
    let (version, suffix) = match s.split_once('-') {
        Some((v, suffix)) => (v, Some(suffix)),
        None => (s, None),
    };
    if let Some(suffix) = suffix
        && (suffix.is_empty()
            || !suffix
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_'))
    {
        return false;
    }
    let parts: Vec<&str> = version.split('.').collect();
    (2..=3).contains(&parts.len())
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Optimize {
    None,
    Speed,
    Size,
    SizeExtra,
}

impl Optimize {
    /// SCons spells these with an underscore, matching the TOML.
    pub fn as_str(self) -> &'static str {
        match self {
            Optimize::None => "none",
            Optimize::Speed => "speed",
            Optimize::Size => "size",
            Optimize::SizeExtra => "size_extra",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lto {
    None,
    Thin,
    Full,
}

impl Lto {
    pub fn as_str(self) -> &'static str {
        match self {
            Lto::None => "none",
            Lto::Thin => "thin",
            Lto::Full => "full",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildOptions {
    pub optimize: Optimize,
    pub lto: Lto,
    pub debug_symbols: bool,
    pub targets: Vec<Target>,
    /// 0 means "let SCons decide"; `--jobs` overrides it.
    pub jobs: u32,
}

impl Default for BuildOptions {
    fn default() -> Self {
        BuildOptions {
            optimize: Optimize::SizeExtra,
            lto: Lto::Full,
            debug_symbols: false,
            targets: vec![Target::Release, Target::Debug],
            jobs: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectConfig {
    pub name: String,
    pub description: String,
    pub godot: GodotSpec,
    pub platforms: Vec<Platform>,
    pub arch: String,
    pub build: BuildOptions,
    /// Feature flag name -> enabled. Ordered for reproducible `custom.py`.
    pub features: BTreeMap<String, bool>,
    /// Allowlist; every other engine module is disabled.
    pub modules: Vec<String>,
    /// Where this config was read from.
    pub path: PathBuf,
    /// Optional output directory override from the TOML (`out = "..."`).
    /// Relative paths are resolved against the config file's directory.
    pub out: Option<String>,
}

impl ProjectConfig {
    pub fn with_godot(&self, godot: GodotSpec) -> ProjectConfig {
        ProjectConfig {
            godot,
            ..self.clone()
        }
    }
}

// ---------------------------------------------------------------------------
// TOML shapes
// ---------------------------------------------------------------------------

/// Accepts real booleans as well as the `yes`/`no` spelling SCons uses.
#[derive(Debug, Clone, Copy)]
struct FlexBool(bool);

impl<'de> Deserialize<'de> for FlexBool {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;

        impl Visitor<'_> for V {
            type Value = FlexBool;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a boolean, or one of \"yes\"/\"no\"/\"true\"/\"false\"/\"on\"/\"off\"/\"1\"/\"0\"")
            }

            fn visit_bool<E: de::Error>(self, v: bool) -> std::result::Result<FlexBool, E> {
                Ok(FlexBool(v))
            }

            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<FlexBool, E> {
                match v.trim().to_ascii_lowercase().as_str() {
                    "yes" | "true" | "on" | "1" => Ok(FlexBool(true)),
                    "no" | "false" | "off" | "0" => Ok(FlexBool(false)),
                    other => Err(E::custom(format!("expected a boolean, got {other:?}"))),
                }
            }
        }

        d.deserialize_any(V)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    name: Option<String>,
    description: Option<String>,
    godot: Option<String>,
    platforms: Option<Vec<String>>,
    arch: Option<String>,
    /// Output directory for templates. Relative paths are next to this file.
    out: Option<String>,
    build: Option<RawBuild>,
    features: Option<BTreeMap<String, FlexBool>>,
    modules: Option<RawModules>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBuild {
    optimize: Option<Optimize>,
    lto: Option<Lto>,
    debug_symbols: Option<FlexBool>,
    targets: Option<Vec<String>>,
    jobs: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawModules {
    enabled: Option<Vec<String>>,
}

// ---------------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------------

/// Resolve a config argument to an absolute path.
///
/// - `None` — walk from the current directory for `godepot.toml`
/// - path to a file — used directly
/// - bare name — `configs/<name>.toml` under a multi-game workspace
pub fn resolve_config_path(spec: Option<&str>, workspace: Option<&Path>) -> Result<PathBuf> {
    match spec {
        None => {
            let cwd = std::env::current_dir().map_err(|e| {
                ConfigError::new(format!("cannot read the current directory: {e}"))
            })?;
            paths::find_local_config(&cwd)
                .map_err(|e| ConfigError::new(e.to_string()))?
                .ok_or_else(|| {
                    ConfigError::new(format!(
                        "no {} found in this directory or its parents.\n\
                         Put a {} next to your Godot project, pass a path to a .toml file, \
                         or use a bare name from a workspace configs/ folder.",
                        paths::LOCAL_CONFIG,
                        paths::LOCAL_CONFIG
                    ))
                })
        }
        Some(spec) => {
            let direct = Path::new(spec);
            if direct.is_file() {
                return paths::absolute(direct).map_err(|e| ConfigError::new(e.to_string()));
            }

            // A path with separators was meant literally and is missing.
            if spec.contains('/') || spec.contains('\\') {
                return Err(ConfigError::new(format!(
                    "config not found: {}",
                    direct.display()
                )));
            }

            let name = spec.strip_suffix(".toml").unwrap_or(spec);
            if let Some(root) = workspace {
                let candidate = configs_dir(root).join(format!("{name}.toml"));
                if candidate.is_file() {
                    return paths::absolute(&candidate)
                        .map_err(|e| ConfigError::new(e.to_string()));
                }
                return Err(ConfigError::new(format!(
                    "config not found: {spec:?} (looked for {}).\n\
                     Add a file under {}, pass a path to a .toml, or place {} in the project.",
                    candidate.display(),
                    configs_dir(root).display(),
                    paths::LOCAL_CONFIG
                )));
            }

            Err(ConfigError::new(format!(
                "config not found: {spec:?}.\n\
                 Pass a path to a .toml file, run from a directory with {}, \
                 or set --root / $GODEPOT_ROOT to a workspace with configs/{name}.toml.",
                paths::LOCAL_CONFIG
            )))
        }
    }
}

/// Project configs under a workspace `configs/`, sorted by name. `example.toml`
/// and files starting with `_` are scaffolding, not projects.
pub fn list_workspace_configs(workspace: &Path) -> Vec<PathBuf> {
    let dir = configs_dir(workspace);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };

    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "toml"))
        .filter(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            name != "example.toml" && !name.starts_with('_')
        })
        .collect();
    found.sort();
    found
}

pub fn load_config(path: &Path) -> Result<ProjectConfig> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| ConfigError::new(format!("cannot read {}: {e}", path.display())))?;
    let raw: RawConfig =
        toml::from_str(&text).map_err(|e| ConfigError::new(format!("{}: {e}", path.display())))?;
    validate(raw, path)
}

pub fn load_config_spec(spec: Option<&str>, workspace: Option<&Path>) -> Result<ProjectConfig> {
    load_config(&resolve_config_path(spec, workspace)?)
}

fn validate(raw: RawConfig, path: &Path) -> Result<ProjectConfig> {
    let field = |msg: String| ConfigError::new(format!("{}: {msg}", path.display()));

    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    // `godepot.toml` is the fixed local filename — prefer an explicit name, else
    // the parent directory when it is already [a-z0-9_]+.
    let default_name = if stem == "godepot" {
        path.parent()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| {
                !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            })
            .unwrap_or(stem)
    } else {
        stem
    };
    let name = raw.name.unwrap_or(default_name);
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Err(field(format!(
            "name must match [a-z0-9_]+ so it is filesystem-safe, got {name:?}"
        )));
    }

    let out = match raw.out {
        None => None,
        Some(value) => {
            let value = value.trim().to_string();
            if value.is_empty() {
                return Err(field("out must be a non-empty path when set".into()));
            }
            Some(value)
        }
    };

    let godot = raw
        .godot
        .ok_or_else(|| field("godot version is required (e.g. '4.7.1-stable')".into()))?
        .parse::<GodotSpec>()
        .map_err(|e| field(e.to_string()))?;

    let platform_names = raw.platforms.unwrap_or_else(|| {
        Platform::ALL
            .iter()
            .map(|p| p.as_str().to_string())
            .collect()
    });
    if platform_names.is_empty() {
        return Err(field("platforms must be a non-empty list".into()));
    }
    let mut platforms: Vec<Platform> = Vec::new();
    for name in &platform_names {
        let platform = name.parse::<Platform>().map_err(&field)?;
        if !platforms.contains(&platform) {
            platforms.push(platform);
        }
    }

    let arch = raw.arch.unwrap_or_else(|| ARCH_X86_64.to_string());
    if arch != ARCH_X86_64 {
        return Err(field(format!(
            "arch {arch:?} is not supported yet (only {ARCH_X86_64:?})"
        )));
    }

    let build = validate_build(raw.build.unwrap_or_default(), &field)?;

    let mut features: BTreeMap<String, bool> = DEFAULT_FEATURES
        .iter()
        .map(|(k, v)| ((*k).to_string(), *v))
        .collect();
    for (key, value) in raw.features.unwrap_or_default() {
        if key.is_empty() {
            return Err(field("feature names must be non-empty".into()));
        }
        features.insert(key, value.0);
    }

    let enabled = raw.modules.and_then(|m| m.enabled).unwrap_or_default();
    let mut modules: Vec<String> = Vec::new();
    for module in enabled {
        let module = module.trim().to_string();
        if module.is_empty() {
            return Err(field("module names must be non-empty".into()));
        }
        if !modules.contains(&module) {
            modules.push(module);
        }
    }
    if modules.is_empty() {
        return Err(field(
            "[modules].enabled must be a non-empty allowlist of module names \
             (everything not listed is compiled out)"
                .into(),
        ));
    }

    Ok(ProjectConfig {
        name,
        description: raw.description.unwrap_or_default(),
        godot,
        platforms,
        arch,
        build,
        features,
        modules,
        path: path.to_path_buf(),
        out,
    })
}

fn validate_build(raw: RawBuild, field: &impl Fn(String) -> ConfigError) -> Result<BuildOptions> {
    let defaults = BuildOptions::default();

    let targets = match raw.targets {
        None => defaults.targets,
        Some(names) if names.is_empty() => {
            return Err(field("build.targets must be a non-empty list".into()));
        }
        Some(names) => {
            let mut targets: Vec<Target> = Vec::new();
            for name in &names {
                let target = name
                    .parse::<Target>()
                    .map_err(|e| field(format!("build.targets: {e}")))?;
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
            targets
        }
    };

    let jobs = match raw.jobs {
        None => defaults.jobs,
        Some(n) if n < 0 => return Err(field("build.jobs must be >= 0".into())),
        Some(n) => {
            u32::try_from(n).map_err(|_| field("build.jobs is unreasonably large".into()))?
        }
    };

    Ok(BuildOptions {
        optimize: raw.optimize.unwrap_or(defaults.optimize),
        lto: raw.lto.unwrap_or(defaults.lto),
        debug_symbols: raw
            .debug_symbols
            .map(|b| b.0)
            .unwrap_or(defaults.debug_symbols),
        targets,
        jobs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("test.toml");
        std::fs::write(&path, body).unwrap();
        path
    }

    const MINIMAL: &str = r#"
name = "game"
godot = "4.7.1-stable"
platforms = ["windows"]
[modules]
enabled = ["gdscript"]
"#;

    #[test]
    fn minimal_config_uses_documented_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = load_config(&write(tmp.path(), MINIMAL)).unwrap();

        assert_eq!(cfg.name, "game");
        assert_eq!(cfg.godot, GodotSpec::Exact("4.7.1-stable".into()));
        assert_eq!(cfg.platforms, vec![Platform::Windows]);
        assert_eq!(cfg.arch, ARCH_X86_64);
        assert_eq!(cfg.build, BuildOptions::default());
        assert!(cfg.features["disable_3d"]);
        assert!(!cfg.features["vulkan"]);
        assert_eq!(cfg.modules, vec!["gdscript"]);
    }

    #[test]
    fn godot_spec_parsing() {
        assert_eq!("latest".parse::<GodotSpec>().unwrap(), GodotSpec::Latest);
        assert_eq!(
            "4.7".parse::<GodotSpec>().unwrap(),
            GodotSpec::MinorLine { major: 4, minor: 7 }
        );
        assert_eq!(
            "4.7.1-stable".parse::<GodotSpec>().unwrap(),
            GodotSpec::Exact("4.7.1-stable".into())
        );
        assert_eq!(
            "4.7.1".parse::<GodotSpec>().unwrap(),
            GodotSpec::Exact("4.7.1".into())
        );
        assert!("master".parse::<GodotSpec>().is_err());
        assert!("".parse::<GodotSpec>().is_err());
        assert!("4.7.1-".parse::<GodotSpec>().is_err());
    }

    #[test]
    fn features_merge_over_defaults_and_accept_yes_no() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = load_config(&write(
            tmp.path(),
            &format!("{MINIMAL}\n[features]\nvulkan = \"yes\"\ncustom_flag = true\n"),
        ))
        .unwrap();

        assert!(cfg.features["vulkan"]);
        assert!(cfg.features["disable_3d"], "defaults survive a merge");
        assert!(cfg.features["custom_flag"]);
    }

    #[test]
    fn duplicate_modules_and_platforms_collapse() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = load_config(&write(
            tmp.path(),
            r#"
name = "game"
godot = "4.7"
platforms = ["windows", "linux", "windows"]
[modules]
enabled = ["zip", "gdscript", "zip"]
"#,
        ))
        .unwrap();

        assert_eq!(cfg.platforms, vec![Platform::Windows, Platform::Linux]);
        assert_eq!(cfg.modules, vec!["zip", "gdscript"]);
    }

    #[test]
    fn empty_module_allowlist_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let err = load_config(&write(
            tmp.path(),
            "name = \"g\"\ngodot = \"4.7\"\n[modules]\nenabled = []\n",
        ))
        .unwrap_err();
        assert!(err.to_string().contains("non-empty allowlist"), "{err}");
    }

    #[test]
    fn bad_platform_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let err = load_config(&write(
            tmp.path(),
            "name = \"g\"\ngodot = \"4.7\"\nplatforms = [\"android\"]\n[modules]\nenabled = [\"gdscript\"]\n",
        ))
        .unwrap_err();
        assert!(err.to_string().contains("unsupported platform"), "{err}");
    }

    #[test]
    fn bad_name_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let err = load_config(&write(
            tmp.path(),
            "name = \"Has Spaces\"\ngodot = \"4.7\"\n[modules]\nenabled = [\"gdscript\"]\n",
        ))
        .unwrap_err();
        assert!(err.to_string().contains("filesystem-safe"), "{err}");
    }

    #[test]
    fn unknown_keys_are_rejected_not_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let err = load_config(&write(
            tmp.path(),
            &format!("{MINIMAL}\nplatfroms = [\"windows\"]\n"),
        ))
        .unwrap_err();
        assert!(err.to_string().contains("platfroms"), "{err}");
    }

    #[test]
    fn negative_jobs_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let err = load_config(&write(
            tmp.path(),
            &format!("{MINIMAL}\n[build]\njobs = -1\n"),
        ))
        .unwrap_err();
        assert!(err.to_string().contains("build.jobs"), "{err}");
    }

    #[test]
    fn name_defaults_to_file_stem() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("my_game.toml");
        std::fs::write(
            &path,
            "godot = \"4.7\"\n[modules]\nenabled = [\"gdscript\"]\n",
        )
        .unwrap();
        assert_eq!(load_config(&path).unwrap().name, "my_game");
    }

    #[test]
    fn list_configs_skips_scaffolding() {
        let tmp = tempfile::tempdir().unwrap();
        let configs = configs_dir(tmp.path());
        std::fs::create_dir_all(&configs).unwrap();
        for name in ["a.toml", "example.toml", "_wip.toml", "notes.md"] {
            std::fs::write(configs.join(name), "").unwrap();
        }

        let found = list_workspace_configs(tmp.path());
        assert_eq!(found.len(), 1);
        assert!(found[0].ends_with("a.toml"));
    }

    #[test]
    fn config_spec_resolves_by_name_and_path() {
        let tmp = tempfile::tempdir().unwrap();
        let configs = configs_dir(tmp.path());
        std::fs::create_dir_all(&configs).unwrap();
        let path = configs.join("game.toml");
        std::fs::write(&path, MINIMAL).unwrap();
        let abs = paths::absolute(&path).unwrap();

        assert_eq!(
            resolve_config_path(Some("game"), Some(tmp.path())).unwrap(),
            abs
        );
        assert_eq!(
            resolve_config_path(Some("game.toml"), Some(tmp.path())).unwrap(),
            abs
        );
        assert_eq!(
            resolve_config_path(Some(&path.to_string_lossy()), Some(tmp.path())).unwrap(),
            abs
        );
        assert!(resolve_config_path(Some("nope"), Some(tmp.path())).is_err());
    }

    #[test]
    fn out_field_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = load_config(&write(
            tmp.path(),
            r#"
name = "game"
godot = "4.7.1-stable"
platforms = ["windows"]
out = "build/templates"
[modules]
enabled = ["gdscript"]
"#,
        ))
        .unwrap();
        assert_eq!(cfg.out.as_deref(), Some("build/templates"));
    }

    #[test]
    fn local_config_name_defaults_to_parent_dir_when_safe() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("my_game");
        std::fs::create_dir_all(&project).unwrap();
        let path = project.join("godepot.toml");
        std::fs::write(
            &path,
            "godot = \"4.7\"\n[modules]\nenabled = [\"gdscript\"]\n",
        )
        .unwrap();
        assert_eq!(load_config(&path).unwrap().name, "my_game");
    }
}
