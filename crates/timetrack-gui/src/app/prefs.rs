/* gui/app/prefs.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Persisted GUI preferences (`gui.conf` in the OS config directory).

use super::theme::ThemePreference;
use std::path::{Path, PathBuf};

/// Locally persisted UI preferences.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct GuiPrefs {
    pub(crate) theme: ThemePreference,
}

#[derive(Clone, Copy)]
enum PrefsOs {
    Linux,
    MacOs,
    Windows,
}

/// Derive the `gui.conf` path from explicit OS environment values so the
/// mapping stays unit-testable without mutating process state.
fn prefs_path_from(
    os: PrefsOs,
    xdg_config_home: Option<&std::ffi::OsStr>,
    app_data: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    let dir = match os {
        PrefsOs::Linux => xdg_config_home
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                home.filter(|v| !v.is_empty())
                    .map(|h| Path::new(h).join(".config"))
            })?,
        PrefsOs::MacOs => home
            .filter(|v| !v.is_empty())
            .map(|h| Path::new(h).join("Library/Application Support"))?,
        PrefsOs::Windows => app_data
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                home.filter(|v| !v.is_empty())
                    .map(|h| Path::new(h).join("AppData/Roaming"))
            })?,
    };
    Some(dir.join("timetrack").join("gui.conf"))
}

pub(crate) fn prefs_path() -> Option<PathBuf> {
    let os = if cfg!(target_os = "macos") {
        PrefsOs::MacOs
    } else if cfg!(windows) {
        PrefsOs::Windows
    } else {
        PrefsOs::Linux
    };
    let xdg = std::env::var_os("XDG_CONFIG_HOME");
    let app_data = std::env::var_os("APPDATA");
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    prefs_path_from(os, xdg.as_deref(), app_data.as_deref(), home.as_deref())
}

pub(crate) fn parse_prefs(text: &str) -> GuiPrefs {
    let mut prefs = GuiPrefs::default();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim() == "theme"
            && let Some(theme) = ThemePreference::parse(value)
        {
            prefs.theme = theme;
        }
    }
    prefs
}

pub(crate) fn format_prefs(prefs: &GuiPrefs) -> String {
    format!("theme={}\n", prefs.theme.as_str())
}

fn load_from(path: &Path) -> GuiPrefs {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_prefs(&text),
        Err(_) => GuiPrefs::default(),
    }
}

fn save_to(path: &Path, prefs: &GuiPrefs) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, format_prefs(prefs));
}

/// Load persisted GUI preferences, falling back cleanly to defaults when
/// absent or unreadable.
pub(crate) fn load_prefs() -> GuiPrefs {
    let Some(path) = prefs_path() else {
        return GuiPrefs::default();
    };
    load_from(&path)
}

/// Persist GUI preferences best-effort; ignore I/O errors so read-only
/// environments remain usable.
pub(crate) fn save_prefs(prefs: &GuiPrefs) {
    let Some(path) = prefs_path() else {
        return;
    };
    save_to(&path, prefs);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn parse_and_format_prefs_round_trip_and_tolerate_garbage() {
        for theme in [
            ThemePreference::System,
            ThemePreference::Light,
            ThemePreference::Dark,
        ] {
            let prefs = GuiPrefs { theme };
            assert_eq!(parse_prefs(&format_prefs(&prefs)), prefs);
        }
        assert_eq!(parse_prefs(""), GuiPrefs::default());
        assert_eq!(
            parse_prefs("# comment\ntheme = light\nunknown = 123\n"),
            GuiPrefs {
                theme: ThemePreference::Light
            }
        );
        assert_eq!(
            parse_prefs("theme=not-a-theme\n"),
            GuiPrefs {
                theme: ThemePreference::Dark
            }
        );
    }

    #[test]
    fn prefs_path_resolves_per_os() {
        assert_eq!(
            prefs_path_from(
                PrefsOs::Linux,
                Some(OsStr::new("/xdg")),
                None,
                Some(OsStr::new("/home/u")),
            ),
            Some(PathBuf::from("/xdg/timetrack/gui.conf"))
        );
        assert_eq!(
            prefs_path_from(PrefsOs::Linux, None, None, Some(OsStr::new("/home/u"))),
            Some(PathBuf::from("/home/u/.config/timetrack/gui.conf"))
        );
        assert_eq!(
            prefs_path_from(PrefsOs::MacOs, None, None, Some(OsStr::new("/Users/u"))),
            Some(PathBuf::from(
                "/Users/u/Library/Application Support/timetrack/gui.conf"
            ))
        );
        assert_eq!(
            prefs_path_from(
                PrefsOs::Windows,
                None,
                Some(OsStr::new(r"C:\AppData")),
                None,
            ),
            Some(
                PathBuf::from(r"C:\AppData")
                    .join("timetrack")
                    .join("gui.conf")
            )
        );
        assert_eq!(prefs_path_from(PrefsOs::Linux, None, None, None), None);
    }

    #[test]
    fn saving_then_loading_round_trips_and_missing_or_garbage_falls_back() {
        let dir = std::env::temp_dir().join(format!("tt-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("nested").join("gui.conf");
        assert_eq!(load_from(&path), GuiPrefs::default());

        for theme in [
            ThemePreference::Light,
            ThemePreference::Dark,
            ThemePreference::System,
        ] {
            save_to(&path, &GuiPrefs { theme });
            assert_eq!(load_from(&path), GuiPrefs { theme });
        }
        std::fs::write(&path, "not a preference file\n").unwrap();
        assert_eq!(load_from(&path), GuiPrefs::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
