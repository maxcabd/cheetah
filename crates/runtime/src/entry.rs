//! The app a device build runs. The runtime knows no apps: an app crate
//! names its own with [`app_entry!`](crate::app_entry) and builds the native
//! library with the `app-entry` feature (`cheetah build-lib`). Without it,
//! or for a name the app doesn't know, the built-in chat demo runs.

#[cfg(any(target_os = "android", target_os = "ios", test, feature = "devserver"))]
use crate::app::Runtime;
#[cfg(feature = "app-entry")]
use std::path::Path;

#[cfg(feature = "app-entry")]
extern "Rust" {
    /// Defined by `app_entry!` in the app crate.
    fn __cheetah_app(name: &str, data: &Path) -> Option<crate::app::Runtime>;
}

/// The runtime for `name`. `store_path` is the host's store file; the app
/// keeps its own data in the same folder.
#[cfg(any(target_os = "android", target_os = "ios", test, feature = "devserver"))]
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn make(name: &str, store_path: &str) -> Runtime {
    #[cfg(feature = "app-entry")]
    {
        let data = Path::new(store_path)
            .parent()
            .unwrap_or_else(|| Path::new("."));
        // SAFETY: the feature is only enabled for builds of an app crate,
        // whose `app_entry!` defines the function with this signature.
        if let Some(runtime) = unsafe { __cheetah_app(name, data) } {
            return runtime;
        }
    }
    let _ = name;
    Runtime::new(crate::demo::ChatApp::new(store_path))
}

/// Names the app's entry point for device builds:
///
/// ```ignore
/// fn make(name: &str, data: &std::path::Path) -> Option<runtime::Runtime> {
///     (name == "myapp").then(|| runtime::Runtime::new(MyApp::new()))
/// }
/// runtime::app_entry!(make);
/// ```
///
/// `name` is the app the host opened (`app` in cheetah.toml, or a launch
/// argument); `data` is a folder the app may keep files in. `None` runs the
/// chat demo.
#[macro_export]
macro_rules! app_entry {
    ($make:path) => {
        #[no_mangle]
        pub fn __cheetah_app(
            name: &str,
            data: &::std::path::Path,
        ) -> ::std::option::Option<$crate::Runtime> {
            $make(name, data)
        }
    };
}
