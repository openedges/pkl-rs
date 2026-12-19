//! Pkl 0.33.2 release metadata mirroring `org.pkl.core.Release` with honest native runtime info.

use std::sync::OnceLock;

/// Compatibility baseline version string.
pub const PKL_VERSION: &str = "0.33.2";
pub const PKL_MAJOR: u32 = 0;
pub const PKL_MINOR: u32 = 33;
pub const PKL_PATCH: u32 = 2;

/// Metadata describing the current Pkl release and host platform.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Release {
    version: String,
    os_name: String,
    os_version: String,
    arch: String,
    flavor: String,
    version_info: String,
}

static CURRENT_RELEASE: OnceLock<Release> = OnceLock::new();

impl Release {
    /// Returns release metadata for this native Pkl 0.33.2 runtime.
    pub fn current() -> &'static Self {
        CURRENT_RELEASE.get_or_init(Self::detect)
    }

    fn detect() -> Self {
        let platform = pkl_host_native::detect_native_platform_metadata();
        let os_name = platform.os_name.to_java_utf8();
        let os_version = platform.os_version.to_java_utf8();
        let arch = platform.cpu_architecture.to_java_utf8();
        let os_part = if os_version.is_empty() {
            os_name.clone()
        } else {
            format!("{os_name} {os_version}")
        };
        let flavor = "native".to_string();
        let version_info = format!("pkl-rs {PKL_VERSION} ({os_part}, {flavor})");
        Self {
            version: PKL_VERSION.to_string(),
            os_name,
            os_version,
            arch,
            flavor,
            version_info,
        }
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub const fn major(&self) -> u32 {
        PKL_MAJOR
    }

    pub const fn minor(&self) -> u32 {
        PKL_MINOR
    }

    pub const fn patch(&self) -> u32 {
        PKL_PATCH
    }

    pub fn os_name(&self) -> &str {
        &self.os_name
    }

    pub fn os_version(&self) -> &str {
        &self.os_version
    }

    pub fn arch(&self) -> &str {
        &self.arch
    }

    pub fn flavor(&self) -> &str {
        &self.flavor
    }

    /// Full version banner, e.g. `pkl-rs 0.33.2 (macOS 27.2, native)`.
    pub fn version_info(&self) -> &str {
        &self.version_info
    }

    /// Tool-specific version banner, e.g. `pkldoc-rs 0.33.2 (macOS 27.2, native)`.
    pub fn tool_version_info(&self, tool_name: &str) -> String {
        let os_part = if self.os_version.is_empty() {
            self.os_name.clone()
        } else {
            format!("{} {}", self.os_name, self.os_version)
        };
        format!("{tool_name} {} ({os_part}, {})", self.version, self.flavor)
    }

    pub fn documentation_homepage(&self) -> String {
        format!("https://pkl-lang.org/main/{PKL_MAJOR}.{PKL_MINOR}/")
    }

    pub fn stdlib_homepage(&self) -> String {
        format!("https://pkl-lang.org/package-docs/pkl/{}/", self.version)
    }
}
