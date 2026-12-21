//! The wallet for phones: `cheetah build-lib` compiles this into the native
//! library the iOS and Android hosts load, with its LDK node on the phone
//! (Mutinynet). On this machine it's empty; the dev server (main.rs)
//! compiles the wallet itself so it can be hot-patched.
#![cfg(any(target_os = "ios", target_os = "android"))]

include!("runtime_paths.rs");

#[allow(dead_code)]
mod wallet;

use runtime::Runtime;
use std::path::Path;
use wallet::node::{Chain, NodeHandle};

/// Keys, wallet and channels go in a `wallet` folder beside the app's store.
fn make(name: &str, data: &Path) -> Option<Runtime> {
    if name != "wallet" {
        return None;
    }
    let node = NodeHandle::spawn(data.join("wallet"), Chain::Mutinynet);
    Some(Runtime::new(wallet::WalletApp::new(Some(node))))
}

runtime::app_entry!(make);
