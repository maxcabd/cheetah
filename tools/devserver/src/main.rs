//! cheetah-devserver: serve an app compiled into the runtime, by name.
//!
//!   cargo run -p cheetah-devserver -- --app chat
//!
//! Apps run their own dev server binary instead (`cheetah dev` in the app;
//! `cheetah dev --hot` patches edits into it).

use cheetah_devserver::{run, AppSource, Options};

fn main() {
    let options = Options::from_args(
        "usage: cheetah-devserver [--app chat] [--port N] [--lan]
         Apps run from their own crate: `cheetah dev` in the app",
    );
    let mut app = "chat".to_string();
    let mut rest = options.rest.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--app" => match rest.next() {
                Some(name) => app = name.clone(),
                None => {
                    eprintln!("--app needs a name");
                    std::process::exit(2);
                }
            },
            other => {
                eprintln!("unknown argument {other:?}; see --help");
                std::process::exit(2);
            }
        }
    }
    run(&app.clone(), options, AppSource::Named(app));
}
