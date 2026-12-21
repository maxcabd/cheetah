// The wallet is written against the runtime's own module paths
// (`crate::app`, ...). These give it the same paths in each crate root that
// compiles it: the dev server (main.rs) and the device library (lib.rs).
mod app {
    pub use runtime::app::*;
}
mod element {
    pub use runtime::element::*;
}
mod native_api {
    pub use runtime::native_api::*;
}
