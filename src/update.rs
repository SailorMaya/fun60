//! Update check against the GitHub releases of the app's repository.
//!
//! A plain request to the public GitHub API with curl, falling back to the GitHub CLI
//! (`gh`) if that fails (for example when the anonymous rate limit is hit). Nothing
//! else is sent: just a request for the latest release of the repository.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};

pub const REPO: &str = "SailorMaya/fnky60";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The running version; debug builds can pretend another with FNKY60_PRETEND_VERSION.
pub fn current_version() -> String {
    #[cfg(debug_assertions)]
    if let Ok(v) = std::env::var("FNKY60_PRETEND_VERSION") {
        return v;
    }
    VERSION.to_string()
}
/// Where this copy was built from, for "Update now".
pub const SOURCE_DIR: &str = env!("CARGO_MANIFEST_DIR");
/// Set at build time (FNKY60_PACKAGED=<package name>) for builds that a package manager
/// installs: the pacman packages fnky60 and fnky60-bin (which the installer makes), and
/// the release binaries. Those never update themselves: running the installer again does.
pub const PACKAGED: Option<&str> = option_env!("FNKY60_PACKAGED");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub notes: String,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// "v1.2.3" or "1.2.3" as numbers; anything after the numbers is ignored.
pub fn parse_version(v: &str) -> Option<Vec<u64>> {
    let v = v.trim().trim_start_matches('v');
    let core = v.split(['-', '+']).next()?;
    let parts: Option<Vec<u64>> = core.split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| !p.is_empty())
}

/// Whether `latest` is newer than `current`.
pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(mut a), Some(mut b)) => {
            let n = a.len().max(b.len());
            a.resize(n, 0);
            b.resize(n, 0);
            a > b
        }
        _ => false,
    }
}

fn parse_release(json: &[u8]) -> Result<Release> {
    let r: ApiRelease = serde_json::from_slice(json).context("unexpected answer from GitHub")?;
    if r.draft || r.prerelease {
        return Err(anyhow!("the latest release is a draft or pre-release"));
    }
    Ok(Release { version: r.tag_name.trim_start_matches('v').to_string(), url: r.html_url, notes: r.body.unwrap_or_default() })
}

fn run(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = cmd.output()?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(anyhow!("{}", err.lines().last().unwrap_or("failed").trim()))
    }
}

/// The latest published release. Blocking: call it off the UI thread.
pub fn latest() -> Result<Release> {
    let path = format!("repos/{REPO}/releases/latest");
    let url = format!("https://api.github.com/{path}");
    let curl = run(Command::new("curl").args([
        "-fsSL",
        "--max-time",
        "15",
        "-H",
        "Accept: application/vnd.github+json",
        "-A",
        "fnky60-update-check",
        &url,
    ]));
    match curl {
        Ok(json) => parse_release(&json),
        Err(curl_err) => match run(Command::new("timeout").args(["20", "gh", "api", &path])) {
            Ok(json) => parse_release(&json),
            Err(_) => Err(anyhow!("GitHub couldn't be reached ({curl_err})")),
        },
    }
}

/// Whether "Update now" can work: not a packaged build, and the source folder is still
/// there and is a git checkout.
pub fn can_self_update() -> bool {
    PACKAGED.is_none()
        && Path::new(SOURCE_DIR).join(".git").exists() && Path::new(SOURCE_DIR).join("install.sh").exists()
}

/// Pull the new version and install it. Blocking and slow (it compiles): off the UI thread.
pub fn self_update() -> Result<String> {
    let dir = SOURCE_DIR;
    let pull = run(Command::new("git").args(["-C", dir, "pull", "--ff-only"])).context("git pull")?;
    let install = run(Command::new("./install.sh").current_dir(dir)).context("install.sh")?;
    let mut msg = String::from_utf8_lossy(&pull).trim().to_string();
    if let Some(last) = String::from_utf8_lossy(&install).lines().last() {
        msg.push('\n');
        msg.push_str(last.trim());
    }
    Ok(msg)
}

/// The update command, for people who'd rather run it themselves.
pub fn update_command() -> String {
    match PACKAGED {
        Some(_) => format!("curl -fsSL https://raw.githubusercontent.com/{REPO}/master/install.sh | bash"),
        None => format!("cd {SOURCE_DIR} && git pull && ./install.sh"),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "yes")]
    pub check_updates: bool,
    /// Interface size in percent (text and everything sized by it).
    #[serde(default = "hundred")]
    pub ui_scale: u32,
    /// Colors: "fnky60", "system", or "gtk:<theme name>" (see ui::appearance::Theme).
    #[serde(default = "app_theme")]
    pub theme: String,
}

fn app_theme() -> String {
    "fnky60".into()
}

fn hundred() -> u32 {
    100
}

fn yes() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self { check_updates: true, ui_scale: 100, theme: app_theme() }
    }
}

fn settings_path() -> PathBuf {
    gtk::glib::user_config_dir().join("fnky60").join("settings.json")
}

impl Settings {
    pub fn load() -> Self {
        std::fs::read_to_string(settings_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let p = settings_path();
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(p, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("v0.3.0", "0.2.0"));
        assert!(is_newer("0.2.1", "0.2.0"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("v0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
        assert!(!is_newer("0.2", "0.2.0"));
        assert!(!is_newer("nonsense", "0.2.0"));
        assert!(is_newer("v0.3.0-beta", "0.2.0"));
    }

    #[test]
    fn release_json() {
        let j = br#"{"tag_name":"v0.3.0","html_url":"https://github.com/x/y/releases/tag/v0.3.0","body":"Notes","draft":false,"prerelease":false}"#;
        let r = parse_release(j).unwrap();
        assert_eq!(r.version, "0.3.0");
        assert_eq!(r.notes, "Notes");
        let pre = br#"{"tag_name":"v0.4.0","html_url":"u","prerelease":true}"#;
        assert!(parse_release(pre).is_err());
    }
}
