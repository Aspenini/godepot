//! Toolchain checks, so a missing dependency surfaces in seconds rather than
//! forty minutes into a build.

use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Result, bail};

use crate::build::PlatformPlan;
use crate::config::ProjectConfig;
use crate::lint;
use crate::naming::Platform;
use crate::platform;
use crate::platform::scons;
use crate::runner::Runner;

enum Status {
    Ok(String),
    Failed(String),
}

struct Check {
    name: String,
    status: Status,
}

impl Check {
    fn run(name: impl Into<String>, check: impl FnOnce() -> Result<String>) -> Self {
        let status = match check() {
            Ok(detail) => Status::Ok(detail),
            Err(err) => Status::Failed(format!("{err:#}")),
        };
        Check {
            name: name.into(),
            status,
        }
    }

    fn report(&self) -> bool {
        match &self.status {
            Status::Ok(detail) => {
                println!("  ok    {:<22} {detail}", self.name);
                true
            }
            Status::Failed(detail) => {
                // Multi-line remedies stay readable under the failing check.
                let indented = detail.replace('\n', "\n        ");
                println!("  FAIL  {:<22} {indented}", self.name);
                false
            }
        }
    }
}

/// Check everything a build of `config` would need. Returns an error if any
/// check failed, so the exit code reflects the diagnosis.
pub fn run(
    config: &ProjectConfig,
    plans: &[PlatformPlan],
    cache: &Path,
    out_dir: &Path,
    scons_roots: &[&Path],
) -> Result<()> {
    println!("config:  {} ({})", config.name, config.path.display());
    println!("engine:  {}", cache.join("godot").display());
    println!("output:  {}", out_dir.display());

    let mut all_ok = Check::run("git", || {
        let version = capture_version("git", &["--version"])?;
        Ok(version)
    })
    .report();

    // Only meaningful once the engine is on disk; before the first build there
    // is nothing to check the allowlist against.
    let source = cache.join("godot");
    if source.join("modules").is_dir() {
        all_ok &= Check::run("modules", || {
            lint::check_modules_exist(config, &source)?;
            Ok(format!("{} named, all present", config.modules.len()))
        })
        .report();
    }

    for plan in plans {
        println!("\n{} (via {})", plan.platform, plan.runner.label());

        let mut checks = Vec::new();

        if plan.runner == Runner::Wsl {
            checks.push(Check::run("wsl", || {
                plan.runner.preflight()?;
                Ok(format!("cache visible as {}", plan.runner.path(cache)))
            }));
        }

        match plan.platform {
            Platform::Windows => checks.push(Check::run("msvc", || {
                let vcvars = platform::windows::find_vcvars()?;
                Ok(vcvars.display().to_string())
            })),
            Platform::Linux => checks.push(Check::run("c++ compiler", || {
                platform::linux::check_toolchain(plan.runner)?;
                Ok("found".into())
            })),
        }

        checks.push(Check::run("scons", || {
            let scons = scons::find(plan.runner, scons_roots)?;
            Ok(scons.describe())
        }));

        for check in &checks {
            all_ok &= check.report();
        }
    }

    // Config lints are advisory: they describe a template that will build and
    // then misbehave, which is not the same as a host that cannot build at all.
    println!();
    if lint::report(config) == 0 {
        println!("  ok    {:<22} nothing looks stripped too far", "config");
    }

    if !all_ok {
        bail!("some checks failed — see above");
    }
    println!("\nAll checks passed.");
    Ok(())
}

fn capture_version(program: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!("not found on PATH")
            } else {
                anyhow::anyhow!("{e}")
            }
        })?;

    if !output.status.success() {
        bail!("{program} exited with {}", output.status);
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failing_check_is_reported_as_failed() {
        let check = Check::run("thing", || bail!("nope"));
        assert!(!check.report());
        assert!(matches!(check.status, Status::Failed(_)));
    }

    #[test]
    fn a_passing_check_is_reported_as_ok() {
        let check = Check::run("thing", || Ok("fine".into()));
        assert!(check.report());
    }

    #[test]
    fn git_is_present_in_any_environment_that_can_build() {
        // git is a hard requirement of this tool; if it is missing here the
        // rest of the suite is running somewhere a build could never work.
        assert!(capture_version("git", &["--version"]).is_ok());
    }
}
