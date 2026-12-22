//! `cheetah build ios`: one command from code to TestFlight, like `eas build`.
//! The build runs on GitHub Actions in the app's own repository: its
//! `.github/workflows/cheetah-build.yml` (written here on first use, like
//! `eas build:configure`) calls Cheetah's reusable build workflow, which
//! checks out the app and Cheetah side by side, runs prebuild, compiles the
//! app's library, and archives, signs and uploads.
//!
//!   1. Signing: if the app's repository doesn't have its certificate and
//!      profile yet, run `cheetah setup ios` for it first (it opens what has
//!      to be clicked in a browser and waits).
//!   2. Code: the build runs on GitHub, so local commits that aren't pushed
//!      would be left out: stop and say so.
//!   3. Queue the workflow, find its run, and follow it step by step until
//!      it uploads (or fails, with the step and the link).
//!
//! `--no-wait` stops after queueing.

use crate::{output_in, Args, Out, BUILD_WORKFLOW};
use cheetah_cli::project::Project;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_secs(15);
const GIVE_UP: Duration = Duration::from_secs(90 * 60);

/// GitHub's REST API for this repository, with the user's token (sent on
/// curl's stdin, never on the command line).
pub(crate) struct GitHub {
    pub repo: String,
    token: String,
}

impl GitHub {
    pub fn new(root: &Path) -> Result<Self, String> {
        let repo = crate::github_repo(root)
            .ok_or("no GitHub `origin` remote; iOS builds run on GitHub Actions")?;
        let (token, _) = crate::github_token()
            .ok_or("log in with the GitHub CLI (gh auth login) or set GITHUB_TOKEN")?;
        Ok(Self { repo, token })
    }

    /// `METHOD /repos/{repo}{path}`: the status and the JSON reply (Null
    /// when there's none).
    pub fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<(u16, Value), String> {
        let mut command = Command::new("curl");
        command
            .args(["-sS", "-o", "-", "-w", "\n%{http_code}", "-X", method])
            .args(["-H", "@-", "-H", "Accept: application/vnd.github+json"]);
        if let Some(body) = body {
            command.args(["-d", &body.to_string()]);
        }
        let mut child = command
            .arg(format!("https://api.github.com/repos/{}{path}", self.repo))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("cannot run curl: {error}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = writeln!(stdin, "Authorization: Bearer {}", self.token);
        }
        let result = child
            .wait_with_output()
            .map_err(|error| format!("curl failed: {error}"))?;
        let text = String::from_utf8_lossy(&result.stdout);
        let (body, status) = text.rsplit_once('\n').unwrap_or(("", &text));
        let status: u16 = status
            .trim()
            .parse()
            .map_err(|_| format!("no answer from GitHub: {}", String::from_utf8_lossy(&result.stderr).trim()))?;
        Ok((status, serde_json::from_str(body).unwrap_or(Value::Null)))
    }

    fn has_secret(&self, name: &str) -> Result<bool, String> {
        match self.call("GET", &format!("/actions/secrets/{name}"), None)? {
            (200, _) => Ok(true),
            (404, _) => Ok(false),
            (status, reply) => Err(format!(
                "can't read the repository's secrets (HTTP {status}: {})",
                reply["message"].as_str().unwrap_or("")
            )),
        }
    }

    fn dispatch_runs(&self, workflow: &str) -> Result<Vec<Value>, String> {
        let (status, reply) = self.call(
            "GET",
            &format!("/actions/workflows/{workflow}/runs?event=workflow_dispatch&per_page=10"),
            None,
        )?;
        if status != 200 {
            return Err(format!("can't list the workflow's runs (HTTP {status})"));
        }
        Ok(reply["workflow_runs"].as_array().cloned().unwrap_or_default())
    }
}

/// The workflow that builds the app, and the inputs to queue it with. An
/// app in its own repository has `cheetah-build.yml`; the framework's
/// example apps share its `testflight.yml`, which takes the app's folder.
fn workflow(project: &Project, dev: bool) -> (String, Value) {
    if project.own_repo() {
        (BUILD_WORKFLOW.into(), json!({"dev_client": dev}))
    } else {
        let folder = project.dir.strip_prefix(&project.framework).unwrap_or(&project.dir);
        let folder = folder.to_string_lossy().replace('\\', "/");
        ("testflight.yml".into(), json!({"app_path": folder, "dev_client": dev}))
    }
}

/// The app repository's build workflow, like the `eas.json` EAS reads: it
/// hands the build to Cheetah's. `build_env` lines become environment
/// variables of the build (e.g. a backend URL from a repository variable).
pub(crate) fn build_workflow(project: &Project) -> String {
    format!(
        r#"# Builds {name} for TestFlight with Cheetah's build workflow, like EAS
# Build: `cheetah build ios [--dev]` and `cheetah testflight` queue it.
# Written by `cheetah build ios`; edit freely.
name: Cheetah build

on:
  workflow_dispatch:
    inputs:
      dev_client:
        description: "Dev build: connects to `cheetah dev` (separate \"{name} Dev\" app)"
        type: boolean
        default: false
      app:
        description: "App that opens on launch (default: cheetah.toml's)"
        type: string
        default: ""
      build_number:
        description: "The build's number (cheetah build gives one past App Store Connect's last)"
        type: string
        default: ""

jobs:
  ios:
    uses: maxcabd/cheetah/.github/workflows/build-ios.yml@main
    with:
      dev_client: ${{{{ inputs.dev_client }}}}
      launch_app: ${{{{ inputs.app }}}}
      build_number: ${{{{ inputs.build_number }}}}
      # Environment for the build, one NAME=value per line.
      build_env: ""
    secrets: inherit
"#,
        name = project.config.name
    )
}

/// Make sure the app's repository has its build workflow. Written when
/// missing; it has to be pushed before GitHub can run it.
fn ensure_workflow(project: &Project, out: &Out) -> Result<(), String> {
    if !project.own_repo() {
        return Ok(());
    }
    let path = project.dir.join(".github/workflows").join(BUILD_WORKFLOW);
    if path.is_file() {
        return Ok(());
    }
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(&path, build_workflow(project)).map_err(|e| format!("{}: {e}", path.display()))?;
    out.say(format!("ok  wrote {}", project.relative(&path)));
    Err(format!(
        "the app's repository needs its build workflow: commit and push {}, then run this again",
        project.relative(&path)
    ))
}

pub(crate) fn ios(project: &Project, dev: bool, wait: bool, out: &Out) -> ExitCode {
    match run(project, dev, wait, out) {
        Ok(summary) => {
            out.data(summary);
            ExitCode::SUCCESS
        }
        Err(error) => out.fail("build", &error),
    }
}

fn run(project: &Project, dev: bool, wait: bool, out: &Out) -> Result<Value, String> {
    let root = project.dir.as_path();
    let app = project.name();
    let config = &project.config;
    ensure_workflow(project, out)?;
    let github = GitHub::new(root)?;
    let bundle = if dev {
        format!("{}.dev", config.ios_bundle_id)
    } else {
        config.ios_bundle_id.clone()
    };
    let kind = if dev { "dev build" } else { "release build" };
    out.say(format!("{} ({bundle}), iOS {kind}", config.name));

    // 1. Signing.
    let profile = crate::signing::profile_secret(&bundle, project);
    let missing: Vec<&str> = [profile.as_str(), "IOS_DISTRIBUTION_P12", "APP_STORE_CONNECT_PRIVATE_KEY"]
        .into_iter()
        .filter(|name| !github.has_secret(name).unwrap_or(true))
        .collect();
    if missing.is_empty() {
        out.say(format!("ok  signing for {bundle} is on GitHub"));
    } else {
        out.say(format!(
            "--  no signing for {bundle} on GitHub yet ({}): setting it up first",
            missing.join(", ")
        ));
        let mut setup = vec![
            "ios".to_string(),
            "--app".into(),
            project.dir.to_string_lossy().into_owned(),
            "--from-build".into(),
        ];
        if !dev {
            setup.push("--release".into());
        }
        crate::setup::run(&Args::parse(setup), out)?;
        if !github.has_secret(&profile)? {
            return Err(format!("setup finished but {profile} still isn't on GitHub"));
        }
        out.say(format!("ok  signing for {bundle} is on GitHub"));
    }

    // 2. Code: what GitHub has is what gets built.
    let branch = crate::current_branch(root).unwrap_or_else(|| "main".into());
    let _ = output_in(root, "git", &["fetch", "-q", "origin", &branch]);
    let ahead = output_in(root, "git", &["rev-list", "--count", &format!("origin/{branch}..HEAD")])
        .and_then(|count| count.trim().parse::<u32>().ok())
        .unwrap_or(0);
    if ahead > 0 {
        return Err(format!(
            "{ahead} local commit{} on {branch} aren't on GitHub, and the build would leave {} out: \
             push first (git push)",
            if ahead == 1 { "" } else { "s" },
            if ahead == 1 { "it" } else { "them" }
        ));
    }
    let head = output_in(root, "git", &["rev-parse", "--short", "HEAD"]).unwrap_or_default();
    let changed = output_in(root, "git", &["status", "--porcelain", "--untracked-files=no"])
        .map_or(0, |status| status.lines().count());
    out.say(format!(
        "ok  building {branch} at {}{}",
        head.trim(),
        if changed > 0 {
            format!(" (your {changed} uncommitted change{} won't be in it)", if changed == 1 { "" } else { "s" })
        } else {
            String::new()
        }
    ));

    // 3. Queue it, and find its run among the ones that were there before.
    let (workflow, mut inputs) = workflow(project, dev);
    // The build number: one past App Store Connect's highest for the
    // bundle, which builds from another repository (another run counter)
    // may have set; when the workflow takes one (older ones don't).
    let number = if workflow_takes_build_number(project) { next_build_number(&bundle) } else { None };
    if let Some(number) = number {
        inputs["build_number"] = json!(number.to_string());
        out.say(format!("ok  build number {number} (one past App Store Connect's last)"));
    }
    let before: HashSet<u64> = github
        .dispatch_runs(&workflow)?
        .iter()
        .filter_map(|run| run["id"].as_u64())
        .collect();
    let body = json!({"ref": branch, "inputs": inputs});
    let (status, reply) = github.call(
        "POST",
        &format!("/actions/workflows/{workflow}/dispatches"),
        Some(&body),
    )?;
    if status == 404 {
        return Err(format!(
            "GitHub has no {workflow} on {branch} in {}: push it first",
            github.repo
        ));
    }
    if status != 204 {
        return Err(format!(
            "GitHub refused to queue the build (HTTP {status}): {}",
            reply["message"].as_str().unwrap_or("")
        ));
    }
    let started = Instant::now();
    let run = wait_for_run(&github, &workflow, &before)?;
    let id = run["id"].as_u64().unwrap_or_default();
    let url = run["html_url"].as_str().unwrap_or_default().to_string();
    out.say(format!("ok  queued: {url}"));
    let summary = json!({
        "command": "build", "platform": "ios", "app": app, "bundle": bundle,
        "dev": dev, "run": id, "url": url,
    });
    if !wait {
        out.say("TestFlight notifies testers when it's ready (usually 15-30 min).");
        return Ok(with(summary, json!({"ok": true, "queued": true})));
    }

    // 4. Follow it.
    let (conclusion, run, failed_step) = follow(&github, id, started, out)?;
    let minutes = started.elapsed().as_secs() / 60;
    if conclusion != "success" {
        let step = failed_step.unwrap_or_else(|| conclusion.clone());
        return Err(format!("the build failed at \"{step}\" after {minutes} min: {url}"));
    }
    let number = number.unwrap_or_else(|| run["run_number"].as_u64().unwrap_or_default());
    out.say(format!(
        "\nUploaded to TestFlight: {} build {number}, in {minutes} min. Apple processes it for a few \
         minutes, then TestFlight offers it to testers.",
        config.name
    ));
    Ok(with(summary, json!({"ok": true, "uploaded": true, "build": number})))
}

/// `cheetah testflight [--message TEXT]`: a release build all
/// the way to installable, like `npx testflight`. Everything `build ios`
/// does, then: wait for Apple to process the build, give it its "What to
/// Test" (`--message`, else the last commit's subject), and make sure the
/// team is in its tester group.
pub(crate) fn testflight(args: &Args, out: &Out) -> ExitCode {
    if let Some(flag) = args.unknown_flags(&["--app", "--message"]) {
        return out.fail("testflight", &format!("unknown option {flag}"));
    }
    let project = match Project::find(args.value("--app")) {
        Ok(project) => project,
        Err(error) => return out.fail("testflight", &error),
    };
    let root = project.dir.as_path();
    let result = run(&project, false, true, out).and_then(|summary| {
        let number = summary["build"].as_u64().ok_or("the build has no number")?;
        let bundle = summary["bundle"].as_str().unwrap_or_default().to_string();
        let message = match args.value("--message") {
            Some(message) => message.to_string(),
            None => output_in(root, "git", &["log", "-1", "--format=%s"])
                .map(|subject| subject.trim().to_string())
                .unwrap_or_default(),
        };
        let name = &project.config.name;
        installable(&bundle, number, &message, out)?;
        out.say(format!(
            "\nReady: install {name} build {number} from the TestFlight app."
        ));
        Ok(with(summary, json!({"installable": true})))
    });
    match result {
        Ok(summary) => {
            out.data(with(summary, json!({"command": "testflight"})));
            ExitCode::SUCCESS
        }
        Err(error) => out.fail("testflight", &error),
    }
}

/// Whether the app's build workflow takes a `build_number` input.
fn workflow_takes_build_number(project: &Project) -> bool {
    project.own_repo()
        && std::fs::read_to_string(project.dir.join(".github/workflows").join(BUILD_WORKFLOW))
            .is_ok_and(|text| text.contains("build_number:"))
}

/// One past the highest build number App Store Connect has for `bundle`,
/// or None when it can't say (no saved API key, no app yet). Past the last
/// one handed out here too (`~/.cheetah/build-numbers.json`): Apple doesn't
/// list a build until it has started processing it, so two builds started
/// minutes apart would otherwise get the same number.
fn next_build_number(bundle: &str) -> Option<u64> {
    let asked = app_store_next_build_number(bundle)?;
    let file = crate::setup::home().join(".cheetah").join("build-numbers.json");
    let mut given: serde_json::Map<String, serde_json::Value> = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let number = asked.max(given.get(bundle).and_then(|n| n.as_u64()).map_or(0, |n| n + 1));
    given.insert(bundle.to_string(), json!(number));
    let _ = std::fs::write(&file, serde_json::to_string_pretty(&given).unwrap_or_default());
    Some(number)
}

fn app_store_next_build_number(bundle: &str) -> Option<u64> {
    let client = crate::setup::saved_client().ok()?;
    let app = crate::setup::find_app(&client, bundle).ok()??;
    let builds = client
        .get(&format!("/v1/builds?filter[app]={app}&sort=-uploadedDate&limit=50&fields[builds]=version"))
        .ok()?;
    let highest = builds["data"]
        .as_array()?
        .iter()
        .filter_map(|build| build["attributes"]["version"].as_str()?.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    Some(highest + 1)
}

/// After the upload: Apple processes the build, then it gets its notes and
/// testers.
fn installable(bundle: &str, number: u64, message: &str, out: &Out) -> Result<(), String> {
    let client = crate::setup::saved_client()?;
    let app = crate::setup::find_app(&client, bundle)?
        .ok_or(format!("no App Store Connect app for {bundle}"))?;

    out.say("..  Apple is processing the build (usually 5-15 min)");
    let start = Instant::now();
    let build = loop {
        if start.elapsed() > Duration::from_secs(60 * 60) {
            return Err("Apple hasn't finished processing it after an hour; check App Store Connect".into());
        }
        // Not listed at first, and a dropped request is no reason to stop.
        let found = client
            .get(&format!(
                "/v1/builds?filter[app]={app}&filter[version]={number}&fields[builds]=processingState"
            ))
            .ok()
            .and_then(|reply| reply["data"].as_array().and_then(|builds| builds.first().cloned()));
        if let Some(build) = found {
            match build["attributes"]["processingState"].as_str() {
                Some("VALID") => break build,
                Some(state @ ("FAILED" | "INVALID")) => {
                    return Err(format!("Apple marked build {number} {state}; App Store Connect says why"))
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_secs(20));
    };
    let build_id = build["id"].as_str().unwrap_or_default();
    out.say(format!(
        "ok  processed by Apple ({} min)",
        start.elapsed().as_secs() / 60
    ));

    if !message.is_empty() {
        let created = client.post(
            "/v1/betaBuildLocalizations",
            &json!({"data": {
                "type": "betaBuildLocalizations",
                "attributes": {"locale": "en-US", "whatsNew": message},
                "relationships": {"build": {"data": {"type": "builds", "id": build_id}}},
            }}),
        );
        match created {
            Ok(_) => out.say(format!("ok  What to Test: {message}")),
            Err(error) => out.say(format!("--  What to Test not set: {error}")),
        }
    }

    match crate::setup::ensure_testers(&client, &app) {
        Ok(0) => out.say("ok  testers: the team is in the \"Cheetah\" group, which gets every build"),
        Ok(added) => out.say(format!("ok  testers: added {added} to the \"Cheetah\" group")),
        Err(error) => out.say(format!(
            "--  testers: {error}; add yourself under the app's TestFlight tab"
        )),
    }
    Ok(())
}

fn with(mut base: Value, extra: Value) -> Value {
    if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            base.insert(key.clone(), value.clone());
        }
    }
    base
}

/// The run GitHub made for the dispatch: the newest one that wasn't there
/// before. It shows up within a few seconds.
fn wait_for_run(github: &GitHub, workflow: &str, before: &HashSet<u64>) -> Result<Value, String> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_secs(3));
        if let Some(run) = github
            .dispatch_runs(workflow)?
            .into_iter()
            .find(|run| run["id"].as_u64().is_some_and(|id| !before.contains(&id)))
        {
            return Ok(run);
        }
    }
    Err("queued, but the run didn't show up on GitHub within a minute".into())
}

/// Print each step as it finishes, until the run does. The conclusion, the
/// run, and the step that failed, if one did.
fn follow(
    github: &GitHub,
    id: u64,
    started: Instant,
    out: &Out,
) -> Result<(String, Value, Option<String>), String> {
    let mut printed = HashSet::new();
    let mut said_waiting = false;
    let mut failed = None;
    while started.elapsed() < GIVE_UP {
        let (_, run) = github.call("GET", &format!("/actions/runs/{id}"), None)?;
        let status = run["status"].as_str().unwrap_or_default().to_string();
        if (status == "queued" || status == "waiting" || status == "pending") && !said_waiting {
            out.say("..  waiting for a runner (a build ahead of it has to finish first)");
            said_waiting = true;
        }
        let (_, jobs) = github.call("GET", &format!("/actions/runs/{id}/jobs"), None)?;
        for step in jobs["jobs"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|job| job["steps"].as_array().cloned().unwrap_or_default())
        {
            let name = step["name"].as_str().unwrap_or_default().to_string();
            let conclusion = step["conclusion"].as_str().unwrap_or_default();
            if conclusion.is_empty() || conclusion == "skipped" || !printed.insert(name.clone()) {
                continue;
            }
            // GitHub's own bookkeeping steps say nothing about the build.
            if name.starts_with("Set up job") || name.starts_with("Post ") || name == "Complete job" {
                continue;
            }
            let mark = if conclusion == "success" { "ok" } else { "!!" };
            out.say(format!(
                "{mark}  {name}  ({} min in)",
                started.elapsed().as_secs() / 60
            ));
            if conclusion == "failure" && failed.is_none() {
                failed = Some(name);
            }
        }
        if status == "completed" {
            let conclusion = run["conclusion"].as_str().unwrap_or("unknown").to_string();
            return Ok((conclusion, run, failed));
        }
        std::thread::sleep(POLL);
    }
    Err(format!(
        "still running after {} min; follow it on GitHub",
        GIVE_UP.as_secs() / 60
    ))
}
