//! `cheetah-render`: the runtime's chat demo as a PNG. Apps render through
//! their own binaries (`cheetah render` in an app runs `<app> render`,
//! which calls `cheetah_render::cli`).
//!
//!   cheetah-render [--out PATH] [--width 393] [--height 852] [--scale 2]
//!                  [--no-glass] [--tap KEY] [--type KEY TEXT]
//!                  [--event KIND KEY PAYLOAD] [--tree]

use runtime::demo::ChatApp;
use runtime::App;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU32, Ordering};

fn make(name: &str) -> Option<Box<dyn App>> {
    // A store of its own per render: tests render side by side.
    static RENDERS: AtomicU32 = AtomicU32::new(0);
    let n = RENDERS.fetch_add(1, Ordering::Relaxed);
    let store = std::env::temp_dir().join(format!("cheetah-render-{}-{n}.redb", std::process::id()));
    (name == "chat").then(|| Box::new(ChatApp::new(&store.to_string_lossy())) as Box<dyn App>)
}

fn main() -> ExitCode {
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/render");
    cheetah_render::cli::main(std::env::args().skip(1), "chat", &make, &out)
}

#[cfg(test)]
mod render_tests {
    use super::make;
    use cheetah_render::cli::{parse, run, Step};
    use serde_json::json;

    fn render(steps: Vec<Step>, out: &std::path::Path) -> Result<serde_json::Value, String> {
        let args = ["--app", "chat", "--tree", "--out", out.to_str().unwrap()];
        let mut options = parse(args.into_iter().map(String::from)).unwrap();
        options.steps = steps;
        run(options, &make, out.parent().unwrap())
    }

    #[test]
    fn renders_a_screen_and_says_what_is_on_it() {
        let out = std::env::temp_dir().join(format!("cheetah-render-{}.png", std::process::id()));
        let report = render(vec![], &out).unwrap();
        assert_eq!(report["ok"], true);
        assert_eq!(report["size"], json!([786, 1704]));
        let image = image::open(&out).unwrap().to_rgba8();
        assert_eq!(image.dimensions(), (786, 1704));
        let colors: std::collections::HashSet<_> = image.pixels().map(|pixel| pixel.0).collect();
        assert!(colors.len() > 50, "only {} colors", colors.len());
        assert!(report["elements"].as_array().is_some_and(|elements| !elements.is_empty()));
        let _ = std::fs::remove_file(out);
    }

    #[test]
    fn unknown_apps_and_keys_are_errors() {
        let out = std::env::temp_dir().join(format!("cheetah-render-tap-{}.png", std::process::id()));
        let error = render(vec![Step::Tap("nope".into())], &out).unwrap_err();
        assert!(error.contains("nope"));
        let options = parse(["--app", "nightshade"].into_iter().map(String::from)).unwrap();
        assert!(run(options, &make, &std::env::temp_dir()).unwrap_err().contains("unknown app"));
    }
}
