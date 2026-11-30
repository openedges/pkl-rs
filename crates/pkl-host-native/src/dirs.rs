//! XDG Base Directories, Windows Known Folders, and `PKL_DEBUG=1` logging
//! mirroring Apple Pkl 0.33.0 `BaseDirectories.java`, `BaseDirectory.java`,
//! `DebugLogger.java`, and `IoUtils.java` (#1809).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Returns `true` iff `PKL_DEBUG` is set to `"1"`.
pub fn is_debug_enabled() -> bool {
    std::env::var_os("PKL_DEBUG").as_deref() == Some(OsStr::new("1"))
}

/// Logs `[pkl] <message>` to `stderr` when `PKL_DEBUG=1` (`DebugLogger.java`).
pub fn debug_log(message: &str) {
    if is_debug_enabled() {
        eprintln!("[pkl] {message}");
    }
}

fn non_empty_env(get_env: &impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    get_env(name).filter(|value| !value.is_empty())
}

fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn user_home_from(get_env: &impl Fn(&str) -> Option<String>, is_windows: bool) -> Option<PathBuf> {
    if is_windows {
        non_empty_env(get_env, "USERPROFILE")
            .or_else(|| non_empty_env(get_env, "HOME"))
            .map(PathBuf::from)
    } else {
        non_empty_env(get_env, "HOME")
            .or_else(|| non_empty_env(get_env, "USERPROFILE"))
            .map(PathBuf::from)
    }
}

fn is_valid_dir_path(raw: &str) -> bool {
    !raw.is_empty() && !raw.contains('\0')
}

/// Legacy `~/.pkl` directory (`IoUtils.getLegacyPklHomeDir()`).
pub fn legacy_pkl_home_dir() -> Option<PathBuf> {
    legacy_pkl_home_dir_from(&process_env, cfg!(windows))
}

pub fn legacy_pkl_home_dir_from(
    get_env: &impl Fn(&str) -> Option<String>,
    is_windows: bool,
) -> Option<PathBuf> {
    user_home_from(get_env, is_windows).map(|home| home.join(".pkl"))
}

struct BaseDirSpec {
    xdg_home_env: &'static str,
    xdg_dirs_env: Option<&'static str>,
    xdg_dirs_default: &'static [&'static str],
    windows_env: &'static str,
    windows_subpath: Option<&'static str>,
    home_default: &'static [&'static str],
}

const CACHE_SPEC: BaseDirSpec = BaseDirSpec {
    xdg_home_env: "XDG_CACHE_HOME",
    xdg_dirs_env: None,
    xdg_dirs_default: &[],
    windows_env: "LOCALAPPDATA",
    windows_subpath: Some("Cache"),
    home_default: &[".cache"],
};

const CONFIG_SPEC: BaseDirSpec = BaseDirSpec {
    xdg_home_env: "XDG_CONFIG_HOME",
    xdg_dirs_env: Some("XDG_CONFIG_DIRS"),
    xdg_dirs_default: &["/etc/xdg"],
    windows_env: "APPDATA",
    windows_subpath: None,
    home_default: &[".config"],
};

const STATE_SPEC: BaseDirSpec = BaseDirSpec {
    xdg_home_env: "XDG_STATE_HOME",
    xdg_dirs_env: None,
    xdg_dirs_default: &[],
    windows_env: "LOCALAPPDATA",
    windows_subpath: None,
    home_default: &[".local", "state"],
};

impl BaseDirSpec {
    /// Resolves the highest-precedence home directory (`BaseDirectory.getHome`):
    /// 1. `$<xdg_home_env>/pkl` (overrides Windows even on Windows)
    /// 2. If `is_windows` and `%<windows_env>%` is set: `%<windows_env>%/pkl[/<windows_subpath>]`
    /// 3. If user home is set: `~/<home_default>/pkl`
    fn home(&self, get_env: &impl Fn(&str) -> Option<String>, is_windows: bool) -> Option<PathBuf> {
        if let Some(raw) = non_empty_env(get_env, self.xdg_home_env) {
            if is_valid_dir_path(&raw) {
                return Some(PathBuf::from(raw).join("pkl"));
            }
            eprintln!(
                "[org.pkl.core.util.BaseDirectory] '{}' env var is an invalid path: Nul character not allowed",
                self.xdg_home_env
            );
        }
        if is_windows && let Some(raw) = non_empty_env(get_env, self.windows_env) {
            if is_valid_dir_path(&raw) {
                let mut dir = PathBuf::from(raw).join("pkl");
                if let Some(sub) = self.windows_subpath {
                    dir.push(sub);
                }
                return Some(dir);
            }
            eprintln!(
                "[org.pkl.core.util.BaseDirectory] '{}' env var is an invalid path: Nul character not allowed",
                self.windows_env
            );
        }
        user_home_from(get_env, is_windows).map(|mut home| {
            for seg in self.home_default {
                home.push(seg);
            }
            home.push("pkl");
            home
        })
    }

    fn search_dirs(
        &self,
        get_env: &impl Fn(&str) -> Option<String>,
        is_windows: bool,
    ) -> Vec<PathBuf> {
        let Some(env_name) = self.xdg_dirs_env else {
            return Vec::new();
        };
        if let Some(raw) = non_empty_env(get_env, env_name) {
            let sep = if is_windows { ';' } else { ':' };
            let mut dirs = Vec::new();
            for segment in raw.split(sep) {
                if segment.is_empty() {
                    continue;
                }
                if is_valid_dir_path(segment) {
                    dirs.push(PathBuf::from(segment).join("pkl"));
                } else {
                    eprintln!(
                        "[org.pkl.core.util.BaseDirectory] '{env_name}' env var contains an invalid path: Nul character not allowed"
                    );
                }
            }
            return dirs;
        }
        self.xdg_dirs_default
            .iter()
            .map(|dir| PathBuf::from(dir).join("pkl"))
            .collect()
    }

    fn first_matching_path(
        &self,
        subpath: &str,
        get_env: &impl Fn(&str) -> Option<String>,
        is_windows: bool,
        predicate: &impl Fn(&Path) -> bool,
    ) -> Option<PathBuf> {
        if let Some(home) = self.home(get_env, is_windows) {
            let candidate = home.join(subpath);
            if predicate(&candidate) {
                return Some(candidate);
            }
        }
        for dir in self.search_dirs(get_env, is_windows) {
            let candidate = dir.join(subpath);
            if predicate(&candidate) {
                return Some(candidate);
            }
        }
        None
    }
}

/// System module cache directory (`IoUtils.getSystemModuleCacheDir()`).
///
/// Precedence (no `~/.pkl/cache` legacy fallback in Pkl 0.33.0):
/// 1. `$XDG_CACHE_HOME/pkl`
/// 2. `%LOCALAPPDATA%/pkl/Cache` (Windows)
/// 3. `~/.cache/pkl`
pub fn system_module_cache_dir() -> Option<PathBuf> {
    resolve_cache_dir_from(&process_env, cfg!(windows))
}

pub fn resolve_cache_dir_from(
    get_env: &impl Fn(&str) -> Option<String>,
    is_windows: bool,
) -> Option<PathBuf> {
    CACHE_SPEC.home(get_env, is_windows)
}

/// System `settings.pkl` file path (`IoUtils.getSystemSettingsFile()`).
///
/// Precedence:
/// 1. `$XDG_CONFIG_HOME/pkl/settings.pkl` (or `%APPDATA%/pkl/settings.pkl` on Windows, or `~/.config/pkl/settings.pkl`)
/// 2. `pkl/settings.pkl` inside `$XDG_CONFIG_DIRS` (or `/etc/xdg/pkl/settings.pkl`)
/// 3. `~/.pkl/settings.pkl` (legacy fallback)
pub fn system_settings_file() -> Option<PathBuf> {
    resolve_settings_file_from(&process_env, cfg!(windows), &|p| p.exists())
}

pub fn resolve_settings_file_from(
    get_env: &impl Fn(&str) -> Option<String>,
    is_windows: bool,
    exists: &impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    CONFIG_SPEC
        .first_matching_path("settings.pkl", get_env, is_windows, exists)
        .or_else(|| legacy_pkl_home_dir_from(get_env, is_windows).map(|h| h.join("settings.pkl")))
}

/// System CA certificates directory (`IoUtils.getSystemCaCertsDir()`).
///
/// Precedence:
/// 1. `$XDG_CONFIG_HOME/pkl/cacerts` (or `%APPDATA%/pkl/cacerts` on Windows, or `~/.config/pkl/cacerts`)
/// 2. `pkl/cacerts` inside `$XDG_CONFIG_DIRS` (or `/etc/xdg/pkl/cacerts`)
/// 3. `~/.pkl/cacerts` (legacy fallback)
pub fn system_ca_certs_dir() -> Option<PathBuf> {
    resolve_ca_certs_dir_from(&process_env, cfg!(windows), &|p| p.is_dir())
}

pub fn resolve_ca_certs_dir_from(
    get_env: &impl Fn(&str) -> Option<String>,
    is_windows: bool,
    is_dir: &impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    CONFIG_SPEC
        .first_matching_path("cacerts", get_env, is_windows, is_dir)
        .or_else(|| legacy_pkl_home_dir_from(get_env, is_windows).map(|h| h.join("cacerts")))
}

/// REPL history file path (`IoUtils.getReplHistoryFile()`).
///
/// Precedence (no `~/.pkl/repl-history` legacy fallback in Pkl 0.33.0):
/// 1. `$XDG_STATE_HOME/pkl/repl-history`
/// 2. `%LOCALAPPDATA%/pkl/repl-history` (Windows)
/// 3. `~/.local/state/pkl/repl-history`
pub fn repl_history_file() -> Option<PathBuf> {
    resolve_repl_history_from(&process_env, cfg!(windows))
}

pub fn resolve_repl_history_from(
    get_env: &impl Fn(&str) -> Option<String>,
    is_windows: bool,
) -> Option<PathBuf> {
    STATE_SPEC
        .home(get_env, is_windows)
        .map(|dir| dir.join("repl-history"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn map_env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key: &str| map.get(key).cloned()
    }

    #[test]
    fn cache_dir_follows_xdg_windows_and_unix_precedence_without_legacy() {
        let unix_default = map_env(&[("HOME", "/home/alice")]);
        assert_eq!(
            resolve_cache_dir_from(&unix_default, false),
            Some(PathBuf::from("/home/alice/.cache/pkl"))
        );

        let unix_xdg = map_env(&[
            ("HOME", "/home/alice"),
            ("XDG_CACHE_HOME", "/tmp/xdg-cache"),
        ]);
        assert_eq!(
            resolve_cache_dir_from(&unix_xdg, false),
            Some(PathBuf::from("/tmp/xdg-cache/pkl"))
        );

        // Empty XDG env var is treated as unset.
        let empty_xdg = map_env(&[("HOME", "/home/alice"), ("XDG_CACHE_HOME", "")]);
        assert_eq!(
            resolve_cache_dir_from(&empty_xdg, false),
            Some(PathBuf::from("/home/alice/.cache/pkl"))
        );

        // Windows LOCALAPPDATA default, overridden by XDG_CACHE_HOME even on Windows.
        let win_default = map_env(&[
            ("USERPROFILE", "C:/Users/alice"),
            ("LOCALAPPDATA", "C:/Users/alice/AppData/Local"),
        ]);
        assert_eq!(
            resolve_cache_dir_from(&win_default, true),
            Some(PathBuf::from("C:/Users/alice/AppData/Local/pkl/Cache"))
        );

        let win_xdg = map_env(&[
            ("USERPROFILE", "C:/Users/alice"),
            ("LOCALAPPDATA", "C:/Users/alice/AppData/Local"),
            ("XDG_CACHE_HOME", "D:/cache"),
        ]);
        assert_eq!(
            resolve_cache_dir_from(&win_xdg, true),
            Some(PathBuf::from("D:/cache/pkl"))
        );
    }

    #[test]
    fn settings_and_cacerts_search_xdg_dirs_and_fallback_to_legacy() {
        let env = map_env(&[
            ("HOME", "/home/alice"),
            ("XDG_CONFIG_HOME", "/custom/cfg"),
            ("XDG_CONFIG_DIRS", "/etc/first:/etc/second"),
        ]);
        let existing: BTreeSet<PathBuf> = [PathBuf::from("/etc/second/pkl/settings.pkl")]
            .into_iter()
            .collect();
        assert_eq!(
            resolve_settings_file_from(&env, false, &|p| existing.contains(p)),
            Some(PathBuf::from("/etc/second/pkl/settings.pkl"))
        );

        // When nothing exists in XDG home/dirs, falls back to ~/.pkl/settings.pkl.
        assert_eq!(
            resolve_settings_file_from(&env, false, &|_| false),
            Some(PathBuf::from("/home/alice/.pkl/settings.pkl"))
        );

        // When XDG_CONFIG_HOME is set, does NOT probe ~/.config before XDG_CONFIG_DIRS.
        let only_dot_config: BTreeSet<PathBuf> = [PathBuf::from("/home/alice/.config/pkl/cacerts")]
            .into_iter()
            .collect();
        assert_eq!(
            resolve_ca_certs_dir_from(&env, false, &|p| only_dot_config.contains(p)),
            Some(PathBuf::from("/home/alice/.pkl/cacerts"))
        );
    }

    #[test]
    fn repl_history_uses_xdg_state_and_returns_none_without_home() {
        let unix = map_env(&[("HOME", "/home/alice")]);
        assert_eq!(
            resolve_repl_history_from(&unix, false),
            Some(PathBuf::from("/home/alice/.local/state/pkl/repl-history"))
        );
        let xdg = map_env(&[("HOME", "/home/alice"), ("XDG_STATE_HOME", "/var/state")]);
        assert_eq!(
            resolve_repl_history_from(&xdg, false),
            Some(PathBuf::from("/var/state/pkl/repl-history"))
        );
        let win = map_env(&[("LOCALAPPDATA", "C:/Users/alice/AppData/Local")]);
        assert_eq!(
            resolve_repl_history_from(&win, true),
            Some(PathBuf::from(
                "C:/Users/alice/AppData/Local/pkl/repl-history"
            ))
        );
        let empty = map_env(&[]);
        assert_eq!(resolve_repl_history_from(&empty, false), None);
    }
}
