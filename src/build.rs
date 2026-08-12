//! Orchestration: pick platforms, generate the profile, check out the engine,
//! run the builds, record what was produced.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::config::ProjectConfig;
use crate::godot;
use crate::lint;
use crate::naming::{Platform, Target, output_name};
use crate::paths::{self, generated_dir};
use crate::platform::{self, scons};
use crate::profile;
use crate::runner::Runner;

#[derive(Debug, Clone)]
pub struct BuildRequest {
    pub config: ProjectConfig,
    /// Subset of the config's platforms; `None` means "whatever this host can build".
    pub platforms: Option<Vec<Platform>>,
    pub release_only: bool,
    /// Overrides `[build].jobs`.
    pub jobs: Option<u32>,
    pub via_wsl: bool,
    pub dry_run: bool,
    /// Shared cache root (engine lives at `<cache>/godot`).
    pub cache: PathBuf,
    /// Where templates are written.
    pub out_dir: PathBuf,
    /// Optional multi-game workspace (for `.venv` discovery).
    pub workspace: Option<PathBuf>,
    pub repo: String,
}

#[derive(Debug)]
pub struct BuildOutput {
    pub platform: Platform,
    pub target: Target,
    pub path: PathBuf,
    pub bytes: u64,
}

/// A platform paired with where its build will run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformPlan {
    pub platform: Platform,
    pub runner: Runner,
}

/// Where a platform can be built from this host, if at all.
fn runner_for(platform: Platform, host: Option<Platform>, via_wsl: bool) -> Option<Runner> {
    if Some(platform) == host {
        return Some(Runner::Local);
    }
    if platform == Platform::Linux && host == Some(Platform::Windows) && via_wsl {
        return Some(Runner::Wsl);
    }
    None
}

fn cannot_build(platform: Platform, host: Option<Platform>) -> String {
    match (platform, host) {
        (Platform::Linux, Some(Platform::Windows)) => {
            "Linux templates need a Linux toolchain — pass --via-wsl to build them \
             inside WSL, or run this command on Linux"
                .to_string()
        }
        (Platform::Windows, _) => {
            "Windows templates need a Windows host with MSVC installed".to_string()
        }
        (p, _) => format!("{p} templates cannot be built on this host"),
    }
}

/// Decide what to build and where.
///
/// An explicit `--platforms` list is honoured strictly: anything unbuildable is
/// an error, because the user asked for it by name. Without it, unbuildable
/// platforms from the config are skipped with a note.
pub fn plan_platforms(
    config: &ProjectConfig,
    requested: Option<&[Platform]>,
    host: Option<Platform>,
    via_wsl: bool,
) -> Result<Vec<PlatformPlan>> {
    if let Some(requested) = requested {
        if requested.is_empty() {
            bail!("--platforms was empty");
        }
        let mut plans = Vec::new();
        for &platform in requested {
            if !config.platforms.contains(&platform) {
                bail!(
                    "platform {platform} is not listed in this config (platforms = [{}])",
                    config
                        .platforms
                        .iter()
                        .map(|p| p.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            let runner = runner_for(platform, host, via_wsl)
                .ok_or_else(|| anyhow::anyhow!("{}", cannot_build(platform, host)))?;
            if !plans.iter().any(|p: &PlatformPlan| p.platform == platform) {
                plans.push(PlatformPlan { platform, runner });
            }
        }
        return Ok(plans);
    }

    let mut plans = Vec::new();
    let mut skipped = Vec::new();
    for &platform in &config.platforms {
        match runner_for(platform, host, via_wsl) {
            Some(runner) => plans.push(PlatformPlan { platform, runner }),
            None => skipped.push(format!("{platform} ({})", cannot_build(platform, host))),
        }
    }

    if plans.is_empty() {
        bail!("nothing to build on this host.\n  {}", skipped.join("\n  "));
    }
    for note in skipped {
        eprintln!("==> Skipping {note}");
    }
    Ok(plans)
}

/// Targets to build, after `--release-only`.
pub fn plan_targets(config: &ProjectConfig, release_only: bool) -> Vec<Target> {
    if release_only {
        vec![Target::Release]
    } else {
        config.build.targets.clone()
    }
}

pub fn run(req: &BuildRequest) -> Result<Vec<BuildOutput>> {
    let config = &req.config;
    let plans = plan_platforms(
        config,
        req.platforms.as_deref(),
        Platform::host(),
        req.via_wsl,
    )?;
    let targets = plan_targets(config, req.release_only);
    let jobs = req.jobs.unwrap_or(config.build.jobs);

    let out_dir = &req.out_dir;
    let profile_path = generated_dir(out_dir).join("custom.py");
    let source = paths::godot_dir(&req.cache);
    let scons_roots = paths::scons_search_roots(&req.cache, config, req.workspace.as_deref());
    let scons_root_refs: Vec<&Path> = scons_roots.iter().map(PathBuf::as_path).collect();

    // Before the network and the compiler: a stripped-too-far config builds
    // cleanly and only shows up as a game that draws nothing.
    lint::report(config);

    let tag = godot::resolve_tag(&config.godot, &req.repo)
        .with_context(|| format!("cannot resolve Godot version {}", config.godot))?;
    if tag == config.godot.to_string() {
        eprintln!("==> Godot {tag}");
    } else {
        eprintln!("==> Godot {} -> {tag}", config.godot);
    }

    if req.dry_run {
        eprintln!("==> Dry run — nothing will be compiled");
        println!("engine source: {}", source.display());
        println!("profile:       {}", profile_path.display());
        println!("output dir:    {}", out_dir.display());
        println!(
            "jobs:          {}",
            if jobs == 0 {
                "scons default".into()
            } else {
                jobs.to_string()
            }
        );
        for plan in &plans {
            for target in &targets {
                println!(
                    "  build {:<8} {:<8} via {:<5} -> {}",
                    plan.platform.as_str(),
                    target.as_str(),
                    plan.runner.label(),
                    output_name(plan.platform, *target, &config.arch)
                );
            }
        }
        println!("\n----- custom.py -----");
        print!("{}", profile::generate(config));
        println!("----- end custom.py -----");
        return Ok(Vec::new());
    }

    // Fail fast on the whole toolchain before a long checkout.
    for plan in &plans {
        plan.runner.preflight()?;
        if plan.platform == Platform::Linux {
            platform::linux::check_toolchain(plan.runner)?;
        }
    }
    let mut toolchains: Vec<(PlatformPlan, scons::Scons, BTreeMap<String, String>)> = Vec::new();
    for plan in &plans {
        let scons = scons::find(plan.runner, &scons_root_refs)?;
        let env = if plan.platform == Platform::Windows {
            platform::windows::msvc_env()?
        } else {
            BTreeMap::new()
        };
        eprintln!(
            "==> {} templates: {} via {}",
            plan.platform,
            scons.describe(),
            plan.runner.label()
        );
        toolchains.push((*plan, scons, env));
    }

    profile::write(config, &profile_path)?;
    eprintln!("==> Wrote {}", profile_path.display());

    godot::ensure_source(&tag, &source, &req.repo)?;
    // Now that there is an engine to check against, a misspelled module is a
    // hard error rather than a module that quietly stays compiled out.
    lint::check_modules_exist(config, &source)?;

    let mut outputs = Vec::new();
    for (plan, scons_tool, env) in &toolchains {
        for &target in &targets {
            eprintln!("======== {} {} ========", plan.platform, target);
            scons::build(
                plan.runner,
                scons_tool,
                &source,
                &profile_path,
                config,
                plan.platform,
                target,
                jobs,
                env.clone(),
            )?;

            let bin_dir = source.join("bin");
            let built = match plan.platform {
                Platform::Windows => {
                    platform::windows::built_binary(&bin_dir, target, &config.arch)?
                }
                Platform::Linux => platform::linux::built_binary(&bin_dir, target, &config.arch)?,
            };
            let dest = out_dir.join(output_name(plan.platform, target, &config.arch));
            let bytes = platform::install(&built, &dest)?;
            eprintln!("==> {} ({:.2} MiB)", dest.display(), mib(bytes));

            outputs.push(BuildOutput {
                platform: plan.platform,
                target,
                path: dest,
                bytes,
            });
        }
    }

    let info = write_build_info(out_dir, config, &tag, &plans, &outputs)?;
    eprintln!("==> Build info: {}", info.display());

    println!("\nTemplates in {}", out_dir.display());
    for output in &outputs {
        println!(
            "  {:<32} {:>8.2} MiB",
            output
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy(),
            mib(output.bytes)
        );
    }
    Ok(outputs)
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

#[derive(Serialize)]
struct BuildInfo<'a> {
    config: &'a str,
    config_path: String,
    description: &'a str,
    godot_requested: String,
    godot_resolved: &'a str,
    platforms: Vec<&'a str>,
    arch: &'a str,
    modules: &'a [String],
    features: &'a BTreeMap<String, bool>,
    build: BuildInfoOptions<'a>,
    outputs: Vec<BuildInfoOutput>,
    built_at: String,
    built_by: &'a str,
    host: BuildInfoHost,
}

#[derive(Serialize)]
struct BuildInfoOptions<'a> {
    optimize: &'a str,
    lto: &'a str,
    debug_symbols: bool,
    targets: Vec<&'a str>,
}

#[derive(Serialize)]
struct BuildInfoOutput {
    platform: &'static str,
    target: &'static str,
    file: String,
    bytes: u64,
}

#[derive(Serialize)]
struct BuildInfoHost {
    os: &'static str,
    arch: &'static str,
}

/// Record what was built, so a template can be traced back to its inputs.
fn write_build_info(
    out_dir: &Path,
    config: &ProjectConfig,
    tag: &str,
    plans: &[PlatformPlan],
    outputs: &[BuildOutput],
) -> Result<PathBuf> {
    let info = BuildInfo {
        config: &config.name,
        config_path: config.path.display().to_string(),
        description: &config.description,
        godot_requested: config.godot.to_string(),
        godot_resolved: tag,
        platforms: plans.iter().map(|p| p.platform.as_str()).collect(),
        arch: &config.arch,
        modules: &config.modules,
        features: &config.features,
        build: BuildInfoOptions {
            optimize: config.build.optimize.as_str(),
            lto: config.build.lto.as_str(),
            debug_symbols: config.build.debug_symbols,
            targets: config.build.targets.iter().map(|t| t.as_str()).collect(),
        },
        outputs: outputs
            .iter()
            .map(|o| BuildInfoOutput {
                platform: o.platform.as_str(),
                target: o.target.as_str(),
                file: o
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                bytes: o.bytes,
            })
            .collect(),
        built_at: OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .unwrap_or_else(|_| "unknown".into()),
        built_by: concat!("godepot ", env!("CARGO_PKG_VERSION")),
        host: BuildInfoHost {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        },
    };

    std::fs::create_dir_all(out_dir)
        .with_context(|| format!("cannot create {}", out_dir.display()))?;
    let path = out_dir.join("build-info.json");
    let mut json = serde_json::to_string_pretty(&info)?;
    json.push('\n');
    std::fs::write(&path, json).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{BuildOptions, GodotSpec};

    fn config(platforms: Vec<Platform>) -> ProjectConfig {
        ProjectConfig {
            name: "t".into(),
            description: String::new(),
            godot: GodotSpec::Exact("4.7.1-stable".into()),
            platforms,
            arch: "x86_64".into(),
            build: BuildOptions::default(),
            features: BTreeMap::new(),
            modules: vec!["gdscript".into()],
            path: PathBuf::from("t.toml"),
            out: None,
        }
    }

    const WINDOWS_HOST: Option<Platform> = Some(Platform::Windows);
    const LINUX_HOST: Option<Platform> = Some(Platform::Linux);

    #[test]
    fn explicit_platform_must_be_in_the_config() {
        let err = plan_platforms(
            &config(vec![Platform::Windows]),
            Some(&[Platform::Linux]),
            LINUX_HOST,
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("not listed"), "{err}");
    }

    #[test]
    fn explicit_subset_is_honoured() {
        let plans = plan_platforms(
            &config(vec![Platform::Windows, Platform::Linux]),
            Some(&[Platform::Windows]),
            WINDOWS_HOST,
            false,
        )
        .unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].platform, Platform::Windows);
        assert_eq!(plans[0].runner, Runner::Local);
    }

    #[test]
    fn explicit_unbuildable_platform_is_an_error_not_a_skip() {
        let err = plan_platforms(
            &config(vec![Platform::Windows, Platform::Linux]),
            Some(&[Platform::Linux]),
            WINDOWS_HOST,
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("--via-wsl"), "{err}");
    }

    #[test]
    fn wsl_makes_linux_reachable_from_windows() {
        let plans = plan_platforms(
            &config(vec![Platform::Windows, Platform::Linux]),
            None,
            WINDOWS_HOST,
            true,
        )
        .unwrap();
        assert_eq!(
            plans,
            vec![
                PlatformPlan {
                    platform: Platform::Windows,
                    runner: Runner::Local
                },
                PlatformPlan {
                    platform: Platform::Linux,
                    runner: Runner::Wsl
                },
            ]
        );
    }

    #[test]
    fn default_selection_skips_what_the_host_cannot_build() {
        let plans = plan_platforms(
            &config(vec![Platform::Windows, Platform::Linux]),
            None,
            LINUX_HOST,
            false,
        )
        .unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].platform, Platform::Linux);
    }

    #[test]
    fn nothing_buildable_is_an_error_that_explains_why() {
        let err =
            plan_platforms(&config(vec![Platform::Windows]), None, LINUX_HOST, false).unwrap_err();
        assert!(err.to_string().contains("nothing to build"), "{err}");
        assert!(err.to_string().contains("MSVC"), "{err}");
    }

    #[test]
    fn release_only_drops_debug() {
        let cfg = config(vec![Platform::Linux]);
        assert_eq!(
            plan_targets(&cfg, false),
            vec![Target::Release, Target::Debug]
        );
        assert_eq!(plan_targets(&cfg, true), vec![Target::Release]);
    }

    #[test]
    fn release_only_still_builds_release_for_a_debug_only_config() {
        let mut cfg = config(vec![Platform::Linux]);
        cfg.build.targets = vec![Target::Debug];
        assert_eq!(plan_targets(&cfg, true), vec![Target::Release]);
    }
}
