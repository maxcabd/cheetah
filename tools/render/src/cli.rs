//! The `cheetah render` command line: a Cheetah app's screen as a PNG, on
//! any machine. It runs the app's own Rust and `.view` files and the runtime's layout, as a phone
//! would, then paints the result: no simulator, device or Mac needed. For
//! seeing a change at once, and for agents, which can't look at a phone.
//!
//!   cheetah render [--app NAME] [--out PATH]
//!                  [--width 393] [--height 852] [--scale 2] [--no-glass]
//!                  [--tap KEY] [--type KEY TEXT] [--event KIND KEY PAYLOAD]
//!                  [--tree]
//!
//! Taps, typing and events run in order, each on the screen the one before
//! left; pending timers then fire at once (animations end, cards build).
//! `--tree` also prints what's on screen, with keys to tap, as JSON. Native
//! views are close stand-ins: SF Symbols are simple line drawings, the map
//! is a plain grid, and web photos are gray.
//!
//! An app's dev server binary runs this (`<app> render ...`, which is what
//! `cheetah render` calls) with its own app, so the app's code is compiled
//! there rather than here.

use crate::text;

use runtime::app::{Action, App, Event, ViewContext, Viewport};
use runtime::element::Element;
use runtime::views::Views;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// One thing to do to the app before rendering.
pub enum Step {
    Tap(String),
    Type(String, String),
    Event(String, String, String),
}

pub struct Options {
    pub app: String,
    pub out: Option<PathBuf>,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    pub glass: bool,
    pub tree: bool,
    pub assets: PathBuf,
    pub steps: Vec<Step>,
}

pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        app: String::new(),
        out: None,
        width: 393.0,
        height: 852.0,
        scale: 2.0,
        glass: true,
        tree: false,
        assets: crate::default_assets(),
        steps: Vec::new(),
    };
    let value = |args: &mut dyn Iterator<Item = String>, flag: &str| {
        args.next().ok_or_else(|| format!("{flag} needs a value"))
    };
    let number = |text: String, flag: &str| text.parse::<f32>().map_err(|_| format!("{flag} needs a number"));
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--app" => options.app = value(&mut args, "--app")?,
            "--out" | "-o" => options.out = Some(value(&mut args, "--out")?.into()),
            "--width" => options.width = number(value(&mut args, "--width")?, "--width")?,
            "--height" => options.height = number(value(&mut args, "--height")?, "--height")?,
            "--scale" => options.scale = number(value(&mut args, "--scale")?, "--scale")?,
            "--no-glass" => options.glass = false,
            "--tree" => options.tree = true,
            "--assets" => options.assets = value(&mut args, "--assets")?.into(),
            "--tap" => options.steps.push(Step::Tap(value(&mut args, "--tap")?)),
            "--type" => {
                let key = value(&mut args, "--type")?;
                options.steps.push(Step::Type(key, value(&mut args, "--type")?));
            }
            "--event" => {
                let kind = value(&mut args, "--event")?;
                let key = value(&mut args, "--event")?;
                options.steps.push(Step::Event(kind, key, value(&mut args, "--event")?));
            }
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(options)
}

/// Builds the app to render by name (`--app`); `None` for a name it
/// doesn't know.
pub type MakeApp<'a> = &'a dyn Fn(&str) -> Option<Box<dyn App>>;

fn event(kind: &str, key: Option<&str>, payload: &str) -> Event {
    Event { id: 0, key: key.map(str::to_string), kind: kind.into(), payload: payload.into() }
}

/// Fire the timers the app asked for, as if their time had passed, until
/// it asks for no more (bounded: a timer may ask again forever).
fn run_timers(app: &mut dyn App) {
    for _ in 0..200 {
        let timers: Vec<String> = app
            .take_actions()
            .into_iter()
            .filter_map(|action| match action {
                Action::Timer { name, .. } => Some(name),
                _ => None,
            })
            .collect();
        if timers.is_empty() {
            return;
        }
        for name in timers {
            app.update(event("timer", None, &name));
        }
    }
}

fn view(app: &dyn App, views: &Views, viewport: Viewport, measurer: &text::Measurer) -> Element {
    app.view(&ViewContext::new(viewport, Some(measurer)).with_views(views))
}

fn find<'e>(element: &'e Element, key: &str) -> Option<&'e Element> {
    if element.key.as_deref() == Some(key) {
        return Some(element);
    }
    element.children.iter().find_map(|child| find(child, key))
}

/// Render `options.app` (made by `make`) after its steps; the JSON report.
/// The PNG goes to `--out`, else `<out_dir>/<app>.png`.
pub fn run(options: Options, make: MakeApp, out_dir: &Path) -> Result<serde_json::Value, String> {
    let fonts = text::Fonts::load(&options.assets)?;
    let measurer = text::Measurer { fonts: &fonts };
    let viewport = Viewport { width: options.width, height: options.height };
    let mut app = make(&options.app).ok_or_else(|| format!("unknown app {:?}", options.app))?;
    let views = Views::parse(&app.views()).map_err(|error| format!("views: {error:?}"))?;
    // What an iPhone reports: notch and home indicator, Liquid Glass.
    app.update(event(
        "host",
        None,
        &json!({"safeTop": 59, "safeBottom": 34, "glass": options.glass, "scale": options.scale}).to_string(),
    ));
    run_timers(app.as_mut());

    for step in &options.steps {
        match step {
            Step::Tap(key) => {
                let screen = view(app.as_ref(), &views, viewport, &measurer);
                let element = find(&screen, key).ok_or_else(|| format!("nothing to tap with key {key}"))?;
                // A `link` navigates, as the host reports it; the rest click.
                match element.props.link.as_deref() {
                    Some(path) => {
                        let payload = json!({
                            "path": path,
                            "transition": element.props.transition.as_deref().unwrap_or("push"),
                            "source": element.props.test_id,
                        });
                        app.update(event("navigate", Some(key), &payload.to_string()));
                    }
                    None => app.update(event("click", Some(key), "")),
                }
            }
            Step::Type(key, typed) => app.update(event("change", Some(key), typed)),
            Step::Event(kind, key, payload) => app.update(event(kind, Some(key), payload)),
        }
        // Native calls (haptics, location, http) have no host here.
        let _ = app.take_native_calls();
        run_timers(app.as_mut());
    }

    let screen = view(app.as_ref(), &views, viewport, &measurer);
    let root = runtime::tree::build(screen);
    let frames = runtime::layout::compute(&root, options.width, options.height, Some(&measurer));
    let (png, drawn) = crate::draw(&root, &frames, (options.width, options.height), options.scale, &options.assets)?;
    let (width, height) = ((options.width * options.scale).round() as u32, (options.height * options.scale).round() as u32);

    let out = options.out.clone().unwrap_or_else(|| out_dir.join(format!("{}.png", options.app)));
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    std::fs::write(&out, png).map_err(|error| format!("{}: {error}", out.display()))?;
    let mut report = json!({"ok": true, "png": out.display().to_string(), "size": [width, height]});
    if options.tree {
        report["elements"] = drawn.into();
    }
    Ok(report)
}

/// The `cheetah-render` command line for an app: parse `args`, render, and
/// print the JSON report. `default_app` is rendered without `--app`; PNGs
/// go to `out_dir` without `--out`.
pub fn main(
    args: impl Iterator<Item = String>,
    default_app: &str,
    make: MakeApp,
    out_dir: &Path,
) -> ExitCode {
    let options = match parse(args) {
        Ok(mut options) => {
            if options.app.is_empty() {
                options.app = default_app.to_string();
            }
            options
        }
        Err(error) => {
            if !error.is_empty() {
                eprintln!("cheetah-render: {error}");
            }
            eprintln!("{}", include_str!("cli.rs").lines().take_while(|line| line.starts_with("//!")).map(|line| line.trim_start_matches("//!").strip_prefix(' ').unwrap_or("")).collect::<Vec<_>>().join("\n"));
            return ExitCode::from(2);
        }
    };
    match run(options, make, out_dir) {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!("{}", json!({"ok": false, "error": error}));
            ExitCode::FAILURE
        }
    }
}

