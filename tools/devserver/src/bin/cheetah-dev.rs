//! cheetah-dev: rebuild and restart a dev server whenever code changes.
//! Connected devices reconnect and re-render on their own. This is the
//! fallback when `dx serve --hot-patch` isn't available or a change can't be
//! patched (e.g. struct fields changed).
//!
//!   cheetah-dev --project ../myapp --bin myapp [server args]   # an app (what `cheetah dev` runs)
//!   cheetah-dev -p cheetah-devserver --bin cheetah-devserver --app chat
//!
//! `--project` is the app's folder (its Cargo.toml); `-p`/`--bin` pick the
//! server to build (default: the runtime's chat demo). Remaining arguments
//! are passed to the server. Build-time environment (e.g. a backend URL the
//! app reads with `option_env!`) passes through to cargo.

use cheetah_devserver::live::{diff, Change};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, SystemTime};

/// The framework's sources an app's server is built from.
const FRAMEWORK: &[&str] = &["crates/runtime/src", "tools/devserver/src", "tools/render/src"];
const POLL: Duration = Duration::from_millis(150);

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn newest(dir: &Path, latest: &mut SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            newest(&path, latest);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            if let Ok(modified) = entry.metadata().and_then(|m| m.modified()) {
                if modified > *latest {
                    *latest = modified;
                }
            }
        }
    }
}

fn snapshot(watch: &[PathBuf]) -> SystemTime {
    let mut latest = SystemTime::UNIX_EPOCH;
    for dir in watch {
        newest(dir, &mut latest);
    }
    latest
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// Contents of every watched source file.
fn contents(watch: &[PathBuf]) -> HashMap<PathBuf, String> {
    let mut files = Vec::new();
    for dir in watch {
        rust_files(dir, &mut files);
    }
    files
        .into_iter()
        .filter_map(|path| std::fs::read_to_string(&path).ok().map(|text| (path, text)))
        .collect()
}

/// True when every difference from the built sources is a literal edit in
/// the app crate, which the running server applies live (no rebuild).
fn literal_only(
    built: &HashMap<PathBuf, String>,
    now: &HashMap<PathBuf, String>,
    app_src: &Path,
) -> bool {
    let mut paths: Vec<&PathBuf> = built.keys().chain(now.keys()).collect();
    paths.sort();
    paths.dedup();
    paths
        .into_iter()
        .all(|path| match (built.get(path), now.get(path)) {
            (Some(a), Some(b)) if a == b => true,
            (Some(a), Some(b)) => {
                path.starts_with(app_src)
                    && matches!(diff(a, b), Change::Literals(_) | Change::Unchanged)
            }
            _ => false, // added or removed file
        })
}

struct Target {
    /// The app's folder, built through its own Cargo.toml; else a package
    /// of the framework's workspace.
    project: Option<PathBuf>,
    package: String,
    bin: String,
}

fn cargo() -> Command {
    Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
}

fn build(root: &Path, target: &Target) -> bool {
    println!("cheetah-dev: building {}...", target.bin);
    let mut command = cargo();
    match &target.project {
        Some(project) => command
            .args(["build", "--bin", &target.bin, "--manifest-path"])
            .arg(project.join("Cargo.toml"))
            .current_dir(project),
        None => command
            .args(["build", "-p", &target.package, "--bin", &target.bin])
            .current_dir(root),
    };
    command.status().map(|status| status.success()).unwrap_or(false)
}

/// Where cargo puts the server: the target folder of the workspace the
/// package is in.
fn server_exe(root: &Path, target: &Target) -> PathBuf {
    let dir = target.project.as_deref().unwrap_or(root);
    let target_dir = cargo()
        .args(["metadata", "--no-deps", "--format-version", "1", "--manifest-path"])
        .arg(dir.join("Cargo.toml"))
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| serde_json::from_slice::<serde_json::Value>(&output.stdout).ok())
        .and_then(|metadata| metadata["target_directory"].as_str().map(PathBuf::from))
        .unwrap_or_else(|| dir.join("target"));
    target_dir
        .join("debug")
        .join(format!("{}{}", target.bin, std::env::consts::EXE_SUFFIX))
}

fn start(exe: &Path, args: &[String]) -> Option<Child> {
    match Command::new(exe)
        .args(args)
        .spawn()
    {
        Ok(child) => Some(child),
        Err(error) => {
            eprintln!("cheetah-dev: could not start the server: {error}");
            None
        }
    }
}

fn stop(child: &mut Option<Child>) {
    if let Some(mut running) = child.take() {
        let _ = running.kill();
        let _ = running.wait();
    }
}

fn main() {
    let root = root();
    let mut target = Target {
        project: None,
        package: "cheetah-devserver".into(),
        bin: "cheetah-devserver".into(),
    };
    let mut args = Vec::new();
    let mut input = std::env::args().skip(1);
    while let Some(arg) = input.next() {
        match arg.as_str() {
            "--project" => target.project = input.next().map(PathBuf::from),
            "-p" | "--package" => target.package = input.next().unwrap_or(target.package),
            "--bin" => target.bin = input.next().unwrap_or(target.bin),
            _ => args.push(arg),
        }
    }
    let app_src = match &target.project {
        Some(project) => project.join("src"),
        None => root.join("apps").join(&target.package).join("src"),
    };
    let mut watch: Vec<PathBuf> = FRAMEWORK.iter().map(|dir| root.join(dir)).collect();
    watch.push(app_src.clone());
    let exe = server_exe(&root, &target);
    let mut child = None;
    let mut seen = snapshot(&watch);
    let mut built = contents(&watch);
    if build(&root, &target) {
        child = start(&exe, &args);
    } else {
        println!("cheetah-dev: build failed; fix the error and save to retry");
    }

    loop {
        std::thread::sleep(POLL);
        if let Some(running) = child.as_mut() {
            if let Ok(Some(status)) = running.try_wait() {
                println!("cheetah-dev: server exited ({status}); restarting on next change");
                child = None;
            }
        }
        let latest = snapshot(&watch);
        if latest <= seen {
            continue;
        }
        // Let a burst of saves settle before rebuilding.
        std::thread::sleep(Duration::from_millis(100));
        seen = snapshot(&watch);
        let now = contents(&watch);
        if child.is_some() && literal_only(&built, &now, &app_src) {
            // The running server applies these itself; keep its state.
            continue;
        }
        println!("cheetah-dev: change detected, reloading");
        // Windows locks a running .exe, so stop before building.
        stop(&mut child);
        if build(&root, &target) {
            built = now;
            child = start(&exe, &args);
        } else {
            println!("cheetah-dev: build failed; fix the error and save to retry");
        }
    }
}
