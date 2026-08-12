//! Argument parsing and command dispatch.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};

use crate::build::{self, BuildRequest};
use crate::config::{self, ProjectConfig};
use crate::doctor;
use crate::godot::{self, GODOT_REPO};
use crate::lint;
use crate::naming::Platform;
use crate::paths::{self, generated_dir};
use crate::profile;

#[derive(Debug, Parser)]
#[command(
    name = "godepot",
    version,
    about = "Build custom, stripped Godot export templates from per-project TOML configs",
    long_about = "Build custom, stripped Godot export templates.\n\n\
        Put a godepot.toml next to your Godot project (or pass a path to any .toml). \
        The tool turns that into a SCons profile, checks out the engine into a shared \
        cache, and writes templates next to the project under export_templates/.\n\n\
        A multi-game workspace with configs/*.toml is still supported via --root.",
    max_term_width = 100
)]
pub struct Cli {
    /// Multi-game workspace root (directory holding configs/)
    ///
    /// Defaults to $GODEPOT_ROOT, else the nearest parent with a configs/ directory.
    /// Not required when using a project-local godepot.toml.
    #[arg(long, global = true, value_name = "DIR")]
    root: Option<PathBuf>,

    /// Shared cache for the Godot engine checkout
    ///
    /// Defaults to $GODEPOT_CACHE, else %LOCALAPPDATA%/godepot (Windows) or
    /// ~/.cache/godepot (Unix).
    #[arg(long, global = true, value_name = "DIR")]
    cache: Option<PathBuf>,

    /// Godot git repository to resolve versions and source from
    #[arg(long, global = true, value_name = "URL", default_value = GODOT_REPO)]
    repo: String,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List project configs (local godepot.toml and/or workspace configs/)
    #[command(visible_alias = "ls")]
    List,

    /// Resolve the Godot version and show what a build would do
    Plan {
        #[command(flatten)]
        target: ConfigArg,
    },

    /// Write the generated SCons custom.py profile without building
    Profile {
        #[command(flatten)]
        target: ConfigArg,

        /// Write to this path instead of <out>/.generated/custom.py
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },

    /// Check that this host has everything a build would need
    Doctor {
        #[command(flatten)]
        target: ConfigArg,

        /// Check only these platforms (must be listed in the config)
        #[arg(long, value_name = "PLATFORM", value_delimiter = ',')]
        platforms: Option<Vec<Platform>>,

        /// Check the WSL toolchain for the Linux templates
        #[arg(long)]
        via_wsl: bool,
    },

    /// Check out the engine and compile the export templates
    Build {
        #[command(flatten)]
        target: ConfigArg,

        /// Build only these platforms (must be listed in the config)
        #[arg(long, value_name = "PLATFORM", value_delimiter = ',')]
        platforms: Option<Vec<Platform>>,

        /// Skip the debug templates
        #[arg(long)]
        release_only: bool,

        /// Parallel compile jobs (overrides [build].jobs)
        #[arg(short, long, value_name = "N")]
        jobs: Option<u32>,

        /// On a Windows host, build the Linux templates inside WSL
        #[arg(long)]
        via_wsl: bool,

        /// Print the plan and the generated profile without compiling
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Debug, Args)]
struct ConfigArg {
    /// Config name, path to a .toml, or omit to find godepot.toml upward from cwd
    #[arg(value_name = "CONFIG")]
    config: Option<String>,

    /// Use this Godot version instead of the config's
    #[arg(long, value_name = "VERSION")]
    godot: Option<String>,
}

impl ConfigArg {
    fn load(&self, workspace: Option<&std::path::Path>) -> Result<ProjectConfig> {
        let mut cfg = config::load_config_spec(self.config.as_deref(), workspace)?;
        if let Some(godot) = &self.godot {
            cfg = cfg.with_godot(godot.parse()?);
        }
        Ok(cfg)
    }
}

struct Layout {
    cache: PathBuf,
    workspace: Option<PathBuf>,
    out_dir: PathBuf,
    scons_roots: Vec<PathBuf>,
}

impl Layout {
    fn for_config(
        cache: PathBuf,
        workspace: Option<PathBuf>,
        config: &ProjectConfig,
    ) -> Result<Self> {
        let out_dir = paths::resolve_out_dir(config)?;
        let scons_roots =
            paths::scons_search_roots(&cache, config, workspace.as_deref());
        Ok(Layout {
            cache,
            workspace,
            out_dir,
            scons_roots,
        })
    }

    fn scons_root_refs(&self) -> Vec<&std::path::Path> {
        self.scons_roots.iter().map(PathBuf::as_path).collect()
    }
}

pub fn run() -> Result<()> {
    let cli = Cli::parse();
    let workspace = paths::resolve_workspace(cli.root)?;
    let cache = paths::resolve_cache(cli.cache)?;

    match cli.command {
        Command::List => list(workspace.as_deref()),
        Command::Plan { target } => {
            let cfg = target.load(workspace.as_deref())?;
            let layout = Layout::for_config(cache, workspace, &cfg)?;
            plan(&cfg, &cli.repo, &layout)
        }
        Command::Profile { target, output } => {
            let cfg = target.load(workspace.as_deref())?;
            let layout = Layout::for_config(cache, workspace, &cfg)?;
            let dest =
                output.unwrap_or_else(|| generated_dir(&layout.out_dir).join("custom.py"));
            profile::write(&cfg, &dest)?;
            println!("{}", dest.display());
            Ok(())
        }
        Command::Doctor {
            target,
            platforms,
            via_wsl,
        } => {
            let cfg = target.load(workspace.as_deref())?;
            let layout = Layout::for_config(cache, workspace, &cfg)?;
            let plans =
                build::plan_platforms(&cfg, platforms.as_deref(), Platform::host(), via_wsl)?;
            doctor::run(
                &cfg,
                &plans,
                &layout.cache,
                &layout.out_dir,
                &layout.scons_root_refs(),
            )
        }
        Command::Build {
            target,
            platforms,
            release_only,
            jobs,
            via_wsl,
            dry_run,
        } => {
            let cfg = target.load(workspace.as_deref())?;
            let layout = Layout::for_config(cache, workspace, &cfg)?;
            let req = BuildRequest {
                config: cfg,
                platforms,
                release_only,
                jobs,
                via_wsl,
                dry_run,
                cache: layout.cache,
                out_dir: layout.out_dir,
                workspace: layout.workspace,
                repo: cli.repo,
            };
            build::run(&req).map(|_| ())
        }
    }
}

fn list(workspace: Option<&std::path::Path>) -> Result<()> {
    let mut rows: Vec<(String, PathBuf)> = Vec::new();

    if let Ok(cwd) = std::env::current_dir()
        && let Some(local) = paths::find_local_config(&cwd)?
    {
        rows.push(("local".into(), local));
    }

    if let Some(ws) = workspace {
        for path in config::list_workspace_configs(ws) {
            if rows.iter().any(|(_, p)| p == &path) {
                continue;
            }
            rows.push(("workspace".into(), path));
        }
    }

    if rows.is_empty() {
        println!(
            "No project configs found.\n\
             \n\
             Project-local: put {} next to your Godot project and run from there.\n\
             Workspace:     create configs/<game>.toml under a folder and pass --root, \
             or set $GODEPOT_ROOT.",
            paths::LOCAL_CONFIG
        );
        return Ok(());
    }

    println!(
        "NAME                     GODOT            PLATFORMS        SOURCE     DESCRIPTION"
    );
    for (source, path) in &rows {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        match config::load_config(path) {
            Ok(cfg) => println!(
                "{:<24} {:<16} {:<16} {:<10} {}",
                cfg.name,
                cfg.godot.to_string(),
                cfg.platforms
                    .iter()
                    .map(|p| p.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
                source,
                cfg.description
            ),
            Err(err) => println!(
                "{stem:<24} <invalid: {}>",
                first_line(&err.to_string())
            ),
        }
    }
    Ok(())
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or(s)
}

fn plan(cfg: &ProjectConfig, repo: &str, layout: &Layout) -> Result<()> {
    let tag = godot::resolve_tag(&cfg.godot, repo)
        .with_context(|| format!("cannot resolve Godot version {}", cfg.godot))?;

    println!("config:      {} ({})", cfg.name, cfg.path.display());
    if !cfg.description.is_empty() {
        println!("description: {}", cfg.description);
    }
    if tag == cfg.godot.to_string() {
        println!("godot:       {tag}");
    } else {
        println!("godot:       {} -> {tag}", cfg.godot);
    }
    println!(
        "engine:      {}",
        paths::godot_dir(&layout.cache).display()
    );
    println!("output:      {}", layout.out_dir.display());
    println!(
        "platforms:   {}",
        cfg.platforms
            .iter()
            .map(|p| p.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!("arch:        {}", cfg.arch);
    println!(
        "targets:     {}",
        cfg.build
            .targets
            .iter()
            .map(|t| t.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!(
        "codegen:     optimize={} lto={} debug_symbols={}",
        cfg.build.optimize.as_str(),
        cfg.build.lto.as_str(),
        cfg.build.debug_symbols
    );
    println!("modules ({}):", cfg.modules.len());
    for module in &cfg.modules {
        println!("  - {module}");
    }
    println!("\n----- custom.py -----");
    print!("{}", profile::generate(cfg));
    println!("----- end custom.py -----");
    lint::report(cfg);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn platforms_accept_a_comma_separated_list() {
        let cli = Cli::try_parse_from([
            "godepot",
            "build",
            "game",
            "--platforms",
            "windows,linux",
        ])
        .unwrap();
        match cli.command {
            Command::Build { platforms, .. } => {
                assert_eq!(platforms, Some(vec![Platform::Windows, Platform::Linux]));
            }
            other => panic!("expected build, got {other:?}"),
        }
    }

    #[test]
    fn config_arg_is_optional_for_build() {
        let cli = Cli::try_parse_from(["godepot", "build", "--dry-run"]).unwrap();
        match cli.command {
            Command::Build { target, dry_run, .. } => {
                assert!(target.config.is_none());
                assert!(dry_run);
            }
            other => panic!("expected build, got {other:?}"),
        }
    }

    #[test]
    fn unknown_platform_is_rejected_at_parse_time() {
        assert!(
            Cli::try_parse_from([
                "godepot",
                "build",
                "game",
                "--platforms",
                "android"
            ])
            .is_err()
        );
    }

    #[test]
    fn root_and_cache_are_global() {
        let cli = Cli::try_parse_from([
            "godepot",
            "list",
            "--root",
            "/w",
            "--cache",
            "/c",
        ])
        .unwrap();
        assert_eq!(cli.root, Some(PathBuf::from("/w")));
        assert_eq!(cli.cache, Some(PathBuf::from("/c")));
    }
}
