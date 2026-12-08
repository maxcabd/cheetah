//! Wallet dev server: runs the wallet and its LDK node on this machine,
//! for a phone in dev mode. The node's keys, wallet and channels stay in
//! the data folder between runs (`~/.cheetah/wallet` unless `--data`).
//!
//!   wallet [--port 8787] [--lan] [--data DIR] [--regtest URL]
//!
//! `--regtest http://user:password@host:port` (or WALLET_REGTEST) runs on a
//! local regtest bitcoind instead of Mutinynet, as `cheetah-regtest` starts
//! one; its data defaults to `~/.cheetah/wallet-regtest`.

// The wallet is written against the runtime crate's own paths, because
// phone builds compile it there; these give it the same paths here.
mod app {
    pub use runtime::app::*;
}
mod element {
    pub use runtime::element::*;
}
mod native_api {
    pub use runtime::native_api::*;
}

mod wallet;

use cheetah_devserver::{run, AppSource, Hot, Options};
use runtime::Runtime;
use std::path::PathBuf;
use wallet::node::{Chain, NodeHandle};

/// `~/.cheetah/NAME`: the node's keys and channels outlive the temp
/// folder being cleared. The temp folder only if there's no home.
fn default_data(name: &str) -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(".cheetah").join(name))
        .unwrap_or_else(|| std::env::temp_dir().join(format!("cheetah-{name}")))
}

fn main() {
    let mut options = Options::from_args(
        "usage: wallet [--port N] [--lan] [--data DIR] [--regtest http://user:password@host:port]",
    );
    options
        .live
        .push(concat!(env!("CARGO_MANIFEST_DIR"), "/src").into());
    let value = |flag: &str| {
        options
            .rest
            .iter()
            .position(|arg| arg == flag)
            .and_then(|at| options.rest.get(at + 1))
            .cloned()
    };
    let chain = match value("--regtest").or_else(|| std::env::var("WALLET_REGTEST").ok()) {
        Some(url) => Chain::regtest(&url).unwrap_or_else(|| {
            eprintln!("wallet: --regtest needs http://user:password@host:port, not {url:?}");
            std::process::exit(2);
        }),
        None => Chain::Mutinynet,
    };
    let data = value("--data").map(PathBuf::from).unwrap_or_else(|| {
        default_data(match chain {
            Chain::Mutinynet => "wallet",
            Chain::Regtest(_) => "wallet-regtest",
        })
    });
    println!("wallet: {} node, data in {}", chain.label(), data.display());
    // One node for the server's life: a phone reconnecting gets a new app
    // around the same node, not a second node on the same files.
    let node = NodeHandle::spawn(data, chain);
    run(
        "wallet",
        options,
        AppSource::custom(move || Runtime::new(Hot(wallet::WalletApp::new(Some(node.clone()))))),
    );
}
