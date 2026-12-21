//! `cheetah build-lib`: compile the app crate into the native library its
//! generated projects link. The app's `lib.rs` names its app with
//! `runtime::app_entry!`; the `app-entry` feature makes the runtime run it.
//! The hosts load it under the runtime's name, so the templates don't
//! change per app: `ios/Libs/Runtime.xcframework` (`libruntime.a`) and
//! `android/app/src/main/jniLibs/<abi>/libruntime.so`.

use crate::Out;
use cheetah_cli::project::Project;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Android ABI -> Rust target.
pub(crate) const ANDROID_ABIS: &[(&str, &str)] = &[
    ("arm64-v8a", "aarch64-linux-android"),
    ("x86_64", "x86_64-linux-android"),
];

const IOS_DEVICE: &str = "aarch64-apple-ios";
const IOS_SIMULATORS: &[&str] = &["aarch64-apple-ios-sim", "x86_64-apple-ios"];

/// Where cargo puts the app's library, and its file stem.
struct Library {
    target_dir: PathBuf,
    name: String,
}

fn library(project: &Project) -> Result<Library, String> {
    let manifest = project.dir.join("Cargo.toml");
    let output = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1", "--manifest-path"])
        .arg(&manifest)
        .output()
        .map_err(|error| format!("cannot run cargo: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let metadata: Value = serde_json::from_slice(&output.stdout).map_err(|error| error.to_string())?;
    let package = project
        .package()
        .ok_or("the app has no Cargo.toml [package]")?;
    let lib = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|candidate| candidate["name"] == package.as_str())
        .flat_map(|candidate| candidate["targets"].as_array().into_iter().flatten())
        .find(|target| {
            target["kind"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|kind| kind == "lib"))
        })
        .ok_or_else(|| {
            format!("{package} has no library: add src/lib.rs with runtime::app_entry!")
        })?;
    Ok(Library {
        target_dir: PathBuf::from(metadata["target_directory"].as_str().unwrap_or("target")),
        name: lib["name"].as_str().unwrap_or(&package).replace('-', "_"),
    })
}

/// `cargo rustc` the app's library for `target` as `crate_type`; the
/// built file.
fn compile(
    project: &Project,
    library: &Library,
    target: &str,
    crate_type: &str,
    release: bool,
    out: &Out,
) -> Result<PathBuf, String> {
    out.say(format!("==> {} for {target}", project.config.name));
    // Dev builds keep call-site metadata for the UI driver and agents.
    let features = if release {
        "runtime/app-entry"
    } else {
        "runtime/app-entry,runtime/source-map"
    };
    let mut command = Command::new("cargo");
    command
        .current_dir(&project.dir)
        .args(["rustc", "--lib", "--release", "--manifest-path"])
        .arg(project.dir.join("Cargo.toml"))
        .args(["--target", target, "--crate-type", crate_type, "--features", features]);
    if out.json {
        command.stdout(std::process::Stdio::null());
    }
    let status = command
        .status()
        .map_err(|error| format!("cannot run cargo: {error}"))?;
    if !status.success() {
        return Err(format!("cargo rustc for {target} failed ({status})"));
    }
    let file = match crate_type {
        "staticlib" => format!("lib{}.a", library.name),
        _ => format!("lib{}.so", library.name),
    };
    let built = library.target_dir.join(target).join("release").join(file);
    if !built.is_file() {
        return Err(format!("cargo built no {}", built.display()));
    }
    Ok(built)
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::copy(from, to)
        .map(|_| ())
        .map_err(|e| format!("copy {} -> {}: {e}", from.display(), to.display()))
}

fn run(command: &mut Command, what: &str) -> Result<(), String> {
    let status = command
        .status()
        .map_err(|error| format!("cannot run {what}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{what} failed ({status})"))
    }
}

/// `<app>/ios/Libs/Runtime.xcframework`: the device library and a universal
/// simulator one. Needs macOS (lipo, xcodebuild).
pub(crate) fn ios(project: &Project, release: bool, out: &Out) -> Result<Vec<PathBuf>, String> {
    let library = library(project)?;
    let mut targets = vec![IOS_DEVICE];
    targets.extend(IOS_SIMULATORS);
    let _ = Command::new("rustup").args(["target", "add"]).args(&targets).status();
    let stage = library.target_dir.join("cheetah-lib/ios");
    let device = compile(project, &library, IOS_DEVICE, "staticlib", release, out)?;
    let device_lib = stage.join(IOS_DEVICE).join("libruntime.a");
    copy(&device, &device_lib)?;
    let mut simulators = Vec::new();
    for target in IOS_SIMULATORS {
        simulators.push(compile(project, &library, target, "staticlib", release, out)?);
    }
    let simulator_lib = stage.join("sim-universal/libruntime.a");
    std::fs::create_dir_all(simulator_lib.parent().unwrap()).map_err(|e| e.to_string())?;
    run(
        Command::new("lipo")
            .arg("-create")
            .args(&simulators)
            .arg("-output")
            .arg(&simulator_lib),
        "lipo",
    )?;
    let framework = project.dir.join("ios/Libs/Runtime.xcframework");
    if framework.exists() {
        std::fs::remove_dir_all(&framework).map_err(|e| format!("{}: {e}", framework.display()))?;
    }
    run(
        Command::new("xcodebuild")
            .arg("-create-xcframework")
            .arg("-library")
            .arg(&device_lib)
            .arg("-library")
            .arg(&simulator_lib)
            .arg("-output")
            .arg(&framework),
        "xcodebuild -create-xcframework",
    )?;
    out.say(format!("Wrote {}", project.relative(&framework)));
    Ok(vec![framework])
}

/// `<app>/android/app/src/main/jniLibs/<abi>/libruntime.so` for each ABI.
/// The NDK linker comes from the cargo config (see the framework's
/// `.cargo/config.toml`).
pub(crate) fn android(
    project: &Project,
    abis: &[&str],
    release: bool,
    out: &Out,
) -> Result<Vec<PathBuf>, String> {
    let library = library(project)?;
    let mut written = Vec::new();
    for abi in abis {
        let target = ANDROID_ABIS
            .iter()
            .find(|(known, _)| known == abi)
            .map(|(_, target)| *target)
            .ok_or_else(|| format!("unknown ABI {abi} (arm64-v8a or x86_64)"))?;
        let built = compile(project, &library, target, "cdylib", release, out)?;
        let to = project
            .dir
            .join("android/app/src/main/jniLibs")
            .join(abi)
            .join("libruntime.so");
        copy(&built, &to)?;
        out.say(format!("Wrote {}", project.relative(&to)));
        written.push(to);
    }
    Ok(written)
}
