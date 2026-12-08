#[cfg(any(target_os = "android", target_os = "ios", test, feature = "devserver"))]
#[cfg_attr(test, allow(dead_code))]
mod actor;
pub mod app;
#[cfg(any(target_os = "android", target_os = "ios", test, feature = "devserver"))]
#[cfg_attr(test, allow(dead_code))]
mod bridge;
pub mod demo;
#[cfg(feature = "devserver")]
pub mod dev;
pub mod diff;
pub mod dynprops;
pub mod element;
pub mod gesture;
#[cfg(target_os = "android")]
mod ffi;
#[cfg(any(target_os = "android", target_os = "ios", test, feature = "devserver"))]
#[cfg_attr(test, allow(dead_code))]
mod gateway;
pub mod http;
#[cfg(target_os = "ios")]
mod ios;
pub mod kv;
pub mod layout;
#[cfg(feature = "devserver")]
pub mod live;
pub mod model;
pub mod native_api;
pub mod nav;
pub mod platform;
// The Nightshade app lives in its own crate (apps/nightshade) so the dev
// server can hot-patch it; device builds compile the same file in here.
// Dev-server builds leave it out: apps/nightshade compiles it itself, and
// including it here would rebuild the whole runtime on every app edit.
#[cfg(not(feature = "devserver"))]
#[path = "../../../apps/nightshade/src/nightshade/mod.rs"]
pub mod nightshade;
pub mod resource;
// The wallet, likewise (apps/wallet); only with the `wallet` feature, since
// it brings LDK Node.
#[cfg(all(feature = "wallet", not(feature = "devserver")))]
#[path = "../../../apps/wallet/src/wallet/mod.rs"]
pub mod wallet;
pub mod router;
pub mod secure_store;
pub mod store;
pub mod tree;
pub mod updates;
pub mod views;
pub mod virtual_list;
mod wire;

pub fn encode_ops(ops: &[Op]) -> Vec<u8> {
    wire::encode(ops)
}

pub use app::{Action, App, Event, HostInfo, Runtime, RuntimeMetrics, ViewContext, Viewport};
pub use diff::Op;
pub use element::{
    button, column, gap_w, glass, hscroll, image, input, list, map, native, row, scroll, sheet,
    spacer, text, Element, Kind, Props,
};
pub use layout::{Frame, TextRequest};
pub use native_api::{NativeCall, NativeEvent};
pub use tree::{build, flatten, FlatTree, UiNode};
