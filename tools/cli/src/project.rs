//! The app a command works on, like an Expo project: a folder with a
//! `cheetah.toml` (and the app's Cargo package), anywhere on disk. The
//! framework it builds with is the Cheetah checkout its `runtime` path
//! dependency points into.

use crate::config::AppConfig;
use std::path::{Path, PathBuf};

pub struct Project {
    /// The app's folder: `cheetah.toml`, `Cargo.toml`, `src/`, `native/`,
    /// and the `ios/` and `android/` projects prebuild generates.
    pub dir: PathBuf,
    /// The Cheetah checkout: runtime, native templates, tools.
    pub framework: PathBuf,
    pub config: AppConfig,
}

impl Project {
    /// The app named by `--app` (a folder with a cheetah.toml, or the name
    /// of one under the framework's `apps/`), else the nearest folder with a
    /// cheetah.toml at or above the current one.
    pub fn find(app: Option<&str>) -> Result<Self, String> {
        let current = std::env::current_dir().map_err(|error| error.to_string())?;
        let dir = match app {
            Some(app) if is_app(Path::new(app)) => PathBuf::from(app),
            Some(app) => {
                let named = crate::repo_root().join("apps").join(app);
                if !is_app(&named) {
                    return Err(format!(
                        "no app `{app}`: give a folder with a cheetah.toml, or run inside one"
                    ));
                }
                named
            }
            None => current
                .ancestors()
                .find(|dir| is_app(dir))
                .map(Path::to_path_buf)
                .ok_or("not inside a Cheetah app (no cheetah.toml here or above); run in one, or pass --app DIR")?,
        };
        Self::at(&dir)
    }

    /// The app in `dir`.
    pub fn at(dir: &Path) -> Result<Self, String> {
        let dir = std::fs::canonicalize(dir)
            .map(|dir| strip_verbatim(&dir))
            .map_err(|error| format!("{}: {error}", dir.display()))?;
        let config = AppConfig::load(&dir)?;
        let framework = framework_of(&dir).unwrap_or_else(crate::repo_root);
        Ok(Self {
            dir,
            framework,
            config,
        })
    }

    /// The app the runtime opens (`app` in cheetah.toml, else the folder).
    pub fn name(&self) -> &str {
        self.config.runtime_app()
    }

    /// The app's Cargo package name, when it has one.
    pub fn package(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.dir.join("Cargo.toml")).ok()?;
        let manifest: toml::Value = toml::from_str(&text).ok()?;
        manifest
            .get("package")?
            .get("name")?
            .as_str()
            .map(str::to_string)
    }

    /// Whether the app is a repository of its own (one app per repo, like
    /// an EAS project), rather than an example inside the framework's.
    pub fn own_repo(&self) -> bool {
        !self.dir.starts_with(&self.framework)
    }

    /// `path` relative to the app, with `/`.
    pub fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.dir)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/")
    }
}

fn is_app(dir: &Path) -> bool {
    dir.join("cheetah.toml").is_file()
}

/// `\\?\C:\x` -> `C:\x`: tools (cargo, git, xcodegen) want plain paths.
fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

/// The checkout holding the `runtime` crate the app depends on, from
/// `runtime = { path = ".../crates/runtime" }` in its Cargo.toml.
fn framework_of(dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
    let manifest: toml::Value = toml::from_str(&text).ok()?;
    let mut tables = vec![manifest.get("dependencies")?];
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        tables.extend(targets.values().filter_map(|target| target.get("dependencies")));
    }
    let path = tables
        .into_iter()
        .find_map(|deps| deps.get("runtime")?.get("path")?.as_str())?;
    let runtime = std::fs::canonicalize(dir.join(path)).ok()?;
    let root = runtime.parent()?.parent()?;
    root.join("crates/runtime/Cargo.toml")
        .is_file()
        .then(|| strip_verbatim(root))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_in_the_framework_resolve_by_name() {
        let project = Project::find(Some("wallet")).unwrap();
        assert!(project.dir.ends_with("apps/wallet") || project.dir.ends_with(r"apps\wallet"));
        assert!(project.framework.join("crates/runtime/Cargo.toml").is_file());
        assert_eq!(project.name(), "wallet");
        assert_eq!(project.package().as_deref(), Some("wallet"));
        assert!(!project.own_repo());
        assert!(Project::find(Some("no-such-app")).is_err());
    }

    #[test]
    fn a_folder_elsewhere_is_its_own_project() {
        let framework = crate::repo_root();
        let dir = std::env::temp_dir().join(format!("cheetah-project-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("cheetah.toml"),
            "name = \"Demo\"\nios_bundle_id = \"com.example.demo\"\nandroid_package = \"com.example.demo\"\n",
        )
        .unwrap();
        let runtime = framework.join("crates/runtime").to_string_lossy().replace('\\', "/");
        std::fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname = \"demo-app\"\n\n[dependencies]\nruntime = {{ path = \"{runtime}\" }}\n"),
        )
        .unwrap();
        let project = Project::find(Some(dir.to_str().unwrap())).unwrap();
        assert!(project.own_repo());
        assert_eq!(project.package().as_deref(), Some("demo-app"));
        assert_eq!(
            std::fs::canonicalize(&project.framework).unwrap(),
            std::fs::canonicalize(&framework).unwrap()
        );
        // The app's name defaults to its folder.
        assert!(project.name().starts_with("cheetah-project-"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
