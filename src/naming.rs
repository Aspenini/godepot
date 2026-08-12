//! Platform / target vocabulary and the canonical output filenames.
//!
//! Output names are what Godot export presets point at, so they are part of
//! this tool's contract — changing them breaks every existing preset.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Windows,
    Linux,
}

impl Platform {
    pub const ALL: [Platform; 2] = [Platform::Windows, Platform::Linux];

    pub fn as_str(self) -> &'static str {
        match self {
            Platform::Windows => "windows",
            Platform::Linux => "linux",
        }
    }

    /// Value passed as `platform=` to SCons.
    pub fn scons_platform(self) -> &'static str {
        match self {
            Platform::Windows => "windows",
            Platform::Linux => "linuxbsd",
        }
    }

    /// The platform this host can build natively, if any.
    pub fn host() -> Option<Platform> {
        if cfg!(windows) {
            Some(Platform::Windows)
        } else if cfg!(target_os = "linux") {
            Some(Platform::Linux)
        } else {
            None
        }
    }
}

impl FromStr for Platform {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "windows" | "win" => Ok(Platform::Windows),
            "linux" | "linuxbsd" => Ok(Platform::Linux),
            other => Err(format!(
                "unsupported platform {other:?} (expected one of: windows, linux)"
            )),
        }
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Release,
    Debug,
}

impl Target {
    pub fn as_str(self) -> &'static str {
        match self {
            Target::Release => "release",
            Target::Debug => "debug",
        }
    }

    /// Value passed as `target=` to SCons.
    pub fn scons_target(self) -> &'static str {
        match self {
            Target::Release => "template_release",
            Target::Debug => "template_debug",
        }
    }
}

impl FromStr for Target {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "release" => Ok(Target::Release),
            "debug" => Ok(Target::Debug),
            other => Err(format!(
                "unknown target {other:?} (expected one of: release, debug)"
            )),
        }
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Canonical filename written under `out/<project>/`.
pub fn output_name(platform: Platform, target: Target, arch: &str) -> String {
    match platform {
        Platform::Windows => format!("windows_{target}_{arch}.exe"),
        Platform::Linux => format!("linux_{target}.{arch}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_names_match_existing_presets() {
        assert_eq!(
            output_name(Platform::Windows, Target::Release, "x86_64"),
            "windows_release_x86_64.exe"
        );
        assert_eq!(
            output_name(Platform::Windows, Target::Debug, "x86_64"),
            "windows_debug_x86_64.exe"
        );
        assert_eq!(
            output_name(Platform::Linux, Target::Release, "x86_64"),
            "linux_release.x86_64"
        );
        assert_eq!(
            output_name(Platform::Linux, Target::Debug, "x86_64"),
            "linux_debug.x86_64"
        );
    }

    #[test]
    fn scons_vocabulary() {
        assert_eq!(Target::Release.scons_target(), "template_release");
        assert_eq!(Target::Debug.scons_target(), "template_debug");
        assert_eq!(Platform::Windows.scons_platform(), "windows");
        assert_eq!(Platform::Linux.scons_platform(), "linuxbsd");
    }

    #[test]
    fn parsing_is_case_insensitive_and_rejects_junk() {
        assert_eq!("Windows".parse::<Platform>().unwrap(), Platform::Windows);
        assert_eq!("linuxbsd".parse::<Platform>().unwrap(), Platform::Linux);
        assert!("android".parse::<Platform>().is_err());
        assert!("profile".parse::<Target>().is_err());
    }
}
