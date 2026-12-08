//! Wallet dev server: runs the wallet and its LDK node on this machine,
//! for a phone in dev mode. The node's keys, wallet and channels stay in
//! the data folder between runs (`~/.cheetah/wallet` unless `--data`).
//!
//!   wallet [--port 8787] [--lan] [--data DIR]

mod wallet;

use cheetah_devserver::{run, AppSource, Hot, Options};
use runtime::Runtime;
use std::path::PathBuf;

/// `~/.cheetah/wallet`: the node's keys and channels outlive the temp
/// folder being cleared. The temp folder only if there's no home.
fn default_data() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(".cheetah").join("wallet"))
        .unwrap_or_else(|| std::env::temp_dir().join("cheetah-wallet"))
}

fn main() {
    let mut options = Options::from_args("usage: wallet [--port N] [--lan] [--data DIR]");
    options
        .live
        .push(concat!(env!("CARGO_MANIFEST_DIR"), "/src").into());
    let data = options
        .rest
        .iter()
        .position(|arg| arg == "--data")
        .and_then(|at| options.rest.get(at + 1))
        .map(PathBuf::from)
        .unwrap_or_else(default_data);
    println!("wallet: node data in {}", data.display());
    // One node for the server's life: a phone reconnecting gets a new app
    // around the same node, not a second node on the same files.
    let node = wallet::node::NodeHandle::spawn(data);
    run(
        "wallet",
        options,
        AppSource::custom(move || Runtime::new(Hot(wallet::WalletApp::new(Some(node.clone()))))),
    );
}
