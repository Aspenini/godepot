//! Resolving Godot version specs to git tags, and keeping `godot/` checked out.

use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};

use crate::config::GodotSpec;

pub const GODOT_REPO: &str = "https://github.com/godotengine/godot.git";

/// A `<major>.<minor>[.<patch>]-stable` release, parsed for ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct StableVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

/// Parse a `*-stable` tag. Pre-releases (`-rc1`, `-beta2`, `-dev`) are not
/// stable releases and return `None`, so `latest` never picks one up.
pub fn parse_stable_tag(tag: &str) -> Option<StableVersion> {
    let tag = tag.strip_prefix("refs/tags/").unwrap_or(tag);
    let version = tag.strip_suffix("-stable")?;

    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = match parts.next() {
        Some(p) => p.parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some(StableVersion {
        major,
        minor,
        patch,
    })
}

fn git(args: &[&str], cwd: Option<&Path>) -> Result<std::process::Output> {
    let mut cmd = Command::new("git");
    cmd.args(args).stdin(Stdio::null());
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    cmd.output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            anyhow!("git not found on PATH — install git and try again")
        } else {
            anyhow!("cannot run git: {e}")
        }
    })
}

fn git_checked(args: &[&str], cwd: Option<&Path>, context: &str) -> Result<()> {
    let mut cmd = Command::new("git");
    cmd.args(args).stdin(Stdio::null());
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    eprintln!("==> git {}", args.join(" "));
    let status = cmd.status().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            anyhow!("git not found on PATH — install git and try again")
        } else {
            anyhow!("cannot run git: {e}")
        }
    })?;
    if !status.success() {
        bail!("{context}");
    }
    Ok(())
}

/// All `*-stable` tags on the remote, lowest version first.
pub fn remote_stable_tags(repo: &str) -> Result<Vec<(StableVersion, String)>> {
    let output = git(&["ls-remote", "--tags", repo], None)?;
    if !output.status.success() {
        bail!(
            "git ls-remote {repo} failed:\n{}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut tags: Vec<(StableVersion, String)> = stdout
        .lines()
        // Peeled entries (`^{}`) duplicate the tag they annotate.
        .filter(|line| !line.contains("^{}"))
        .filter_map(|line| line.split_whitespace().nth(1))
        .filter_map(|refname| refname.strip_prefix("refs/tags/"))
        .filter_map(|name| parse_stable_tag(name).map(|v| (v, name.to_string())))
        .collect();

    tags.sort();
    tags.dedup_by(|a, b| a.1 == b.1);
    Ok(tags)
}

/// Turn a config's version spec into an exact git tag. Exact tags are used
/// verbatim and cost no network round-trip.
pub fn resolve_tag(spec: &GodotSpec, repo: &str) -> Result<String> {
    match spec {
        GodotSpec::Exact(tag) => Ok(tag.clone()),
        GodotSpec::Latest => {
            let tags = remote_stable_tags(repo)?;
            tags.last()
                .map(|(_, name)| name.clone())
                .ok_or_else(|| anyhow!("no stable tags found on {repo}"))
        }
        GodotSpec::MinorLine { major, minor } => {
            let tags = remote_stable_tags(repo)?;
            tags.iter()
                .rfind(|(v, _)| v.major == *major && v.minor == *minor)
                .map(|(_, name)| name.clone())
                .ok_or_else(|| anyhow!("no stable tag found for Godot {major}.{minor}.* on {repo}"))
        }
    }
}

/// The exact tag `source` is checked out at, if any.
pub fn current_tag(source: &Path) -> Option<String> {
    if !source.join(".git").exists() {
        return None;
    }
    let output = git(&["describe", "--tags", "--exact-match"], Some(source)).ok()?;
    if !output.status.success() {
        return None;
    }
    let tag = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!tag.is_empty()).then_some(tag)
}

/// Ensure `source` holds a Godot checkout at `tag`, cloning or switching as
/// needed. One shared shallow checkout is reused across projects; switching
/// tags invalidates SCons's object cache and forces a long rebuild.
pub fn ensure_source(tag: &str, source: &Path, repo: &str) -> Result<()> {
    if !source.join(".git").exists() {
        if source.exists()
            && std::fs::read_dir(source)
                .map(|mut d| d.next().is_some())
                .unwrap_or(false)
        {
            bail!(
                "{} exists but is not a git checkout — move or delete it first",
                source.display()
            );
        }
        if let Some(parent) = source.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
        eprintln!("==> Cloning Godot {tag} into {} ...", source.display());
        return git_checked(
            &[
                "clone",
                "--depth",
                "1",
                "--branch",
                tag,
                repo,
                &source.display().to_string(),
            ],
            None,
            &format!("git clone failed for tag {tag} (does that tag exist?)"),
        );
    }

    match current_tag(source) {
        Some(current) if current == tag => {
            eprintln!("==> Godot source already at {tag}");
            return Ok(());
        }
        Some(current) => {
            eprintln!("==> Switching Godot source {current} -> {tag} (expect a full rebuild) ...")
        }
        None => eprintln!("==> Checking out Godot {tag} (expect a full rebuild) ..."),
    }

    // A shallow clone has no tag objects beyond the one it was made from.
    let fetched = git_checked(
        &["fetch", "--depth", "1", "origin", "tag", tag],
        Some(source),
        "fetch failed",
    )
    .or_else(|_| {
        git_checked(
            &[
                "fetch",
                "--depth",
                "1",
                "origin",
                &format!("refs/tags/{tag}:refs/tags/{tag}"),
            ],
            Some(source),
            "fetch failed",
        )
    });
    fetched.with_context(|| format!("cannot fetch Godot tag {tag} from {repo}"))?;

    git_checked(
        &["checkout", "--force", tag],
        Some(source),
        &format!("git checkout {tag} failed"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_tags_parse_with_optional_patch() {
        assert_eq!(
            parse_stable_tag("4.7.1-stable"),
            Some(StableVersion {
                major: 4,
                minor: 7,
                patch: 1
            })
        );
        assert_eq!(
            parse_stable_tag("refs/tags/4.3-stable"),
            Some(StableVersion {
                major: 4,
                minor: 3,
                patch: 0
            })
        );
    }

    #[test]
    fn pre_releases_are_not_stable() {
        assert_eq!(parse_stable_tag("4.7.1-rc1"), None);
        assert_eq!(parse_stable_tag("4.7-beta2"), None);
        assert_eq!(parse_stable_tag("4.7.1-dev"), None);
        assert_eq!(parse_stable_tag("master"), None);
        assert_eq!(parse_stable_tag("4.7.1.2-stable"), None);
    }

    #[test]
    fn versions_order_numerically_not_lexically() {
        let mut tags = ["4.9.0-stable", "4.10.0-stable", "4.7.1-stable"]
            .map(|t| (parse_stable_tag(t).unwrap(), t.to_string()))
            .to_vec();
        tags.sort();
        assert_eq!(tags.last().unwrap().1, "4.10.0-stable");
    }

    #[test]
    fn exact_tags_resolve_without_network() {
        let spec = GodotSpec::Exact("4.7.1-stable".into());
        assert_eq!(resolve_tag(&spec, "unused://repo").unwrap(), "4.7.1-stable");
    }
}
