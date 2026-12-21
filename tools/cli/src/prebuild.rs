//! `cheetah prebuild`: generate the app's native projects, like `expo
//! prebuild`. The framework's `ios/` and `android/` are templates: prebuild
//! copies them into the app (`<app>/ios`, `<app>/android`, which the app's
//! git ignores) and writes its `cheetah.toml` into the copies. Generated
//! sections sit between `cheetah:<name>:begin` and `cheetah:<name>:end`
//! markers in the templates; whole generated files say so at the top.

use crate::config::{AppConfig, PERMISSIONS};
use crate::project::Project;
use std::path::{Path, PathBuf};

/// One file prebuild writes, with its new contents.
pub struct Output {
    pub path: PathBuf,
    pub contents: Vec<u8>,
    /// Text: written with the line endings the file already has.
    pub text: bool,
}

/// Lists the template files prebuild copied, so the next run removes the
/// ones the template no longer has.
const MANIFEST: &str = ".cheetah-template";

pub struct Plan {
    pub outputs: Vec<Output>,
    /// Files an earlier prebuild copied that the template no longer has.
    pub removed: Vec<PathBuf>,
}

/// Everything prebuild would write for the project (nothing is written
/// yet). `dev` makes the iOS dev build: `.dev` bundle ID, "<name> Dev", and
/// the dev server connection compiled into Release.
pub fn plan(project: &Project, dev: bool) -> Result<Plan, String> {
    let template = &project.framework;
    let app = &project.dir;
    let config = &project.config;
    let native = app.join("native");
    let mut outputs = Vec::new();
    let text = |path: PathBuf, contents: String| Output {
        path,
        contents: contents.into_bytes(),
        text: true,
    };

    // iOS: project.yml, Info.plist, entitlements, module list. The
    // framework's own UI tests stay out of apps.
    let source = read(&template.join("ios/project.yml"))?;
    let mut project_yml = replace_block(&source, "settings", &ios_settings(config, dev))?;
    project_yml = replace_block(&project_yml, "sources", &ios_sources(&native))?;
    for block in ["tests", "test-build", "test-scheme"] {
        project_yml = replace_block(&project_yml, block, &[])?;
    }
    outputs.push(text(app.join("ios/project.yml"), project_yml));

    let plist = read(&template.join("ios/Cheetah/Info.plist"))?;
    let plist = replace_block(&plist, "permissions", &plist_permissions(config))?;
    let plist = replace_block(&plist, "schemes", &plist_schemes(config))?;
    let plist = replace_block(&plist, "launch", &plist_launch(config))?;
    outputs.push(text(app.join("ios/Cheetah/Info.plist"), plist));

    outputs.push(text(
        app.join("ios/Cheetah/Assets.xcassets/LaunchBackground.colorset/Contents.json"),
        launch_color(config)?,
    ));
    // The app's own icon and launch logo, over the template's.
    let assets = app.join("ios/Cheetah/Assets.xcassets");
    if let Some(icon) = &config.icon {
        outputs.push(Output {
            path: assets.join("AppIcon.appiconset/AppIcon-1024.png"),
            contents: app_icon(&app.join(icon))?,
            text: false,
        });
    }
    if let Some(splash) = &config.splash {
        let file = app.join(splash);
        let bytes = std::fs::read(&file).map_err(|error| format!("splash {}: {error}", file.display()))?;
        png_info(&bytes).ok_or_else(|| format!("splash {} isn't a PNG", file.display()))?;
        outputs.push(Output {
            path: assets.join("LaunchLogo.imageset/splash@3x.png"),
            contents: bytes,
            text: false,
        });
        outputs.push(text(assets.join("LaunchLogo.imageset/Contents.json"), LAUNCH_LOGO_SET.into()));
    }
    outputs.push(text(
        app.join("ios/Cheetah/Generated/Cheetah.entitlements"),
        entitlements(config),
    ));
    outputs.push(text(
        app.join("ios/Cheetah/Generated/GeneratedModules.swift"),
        swift_modules(config),
    ));

    // Android: gradle properties, manifest, module list.
    outputs.push(text(
        app.join("android/app/cheetah.properties"),
        android_properties(config, &native),
    ));
    let manifest = read(&template.join("android/app/src/main/AndroidManifest.xml"))?;
    let manifest = replace_block(&manifest, "permissions", &android_permissions(config))?;
    let manifest = replace_block(&manifest, "links", &android_links(config))?;
    outputs.push(text(
        app.join("android/app/src/main/AndroidManifest.xml"),
        manifest,
    ));
    outputs.push(text(
        app.join("android/app/src/main/java/com/example/rustui/GeneratedModules.kt"),
        kotlin_modules(config),
    ));
    outputs.extend(android_brand(config, app)?);

    // The app's own images, where `asset://name` finds them: the iOS
    // bundle's resources and Android's assets.
    for (name, bytes) in app_images(config, app)? {
        for folder in ["ios/Cheetah/Assets", "android/app/src/main/assets"] {
            outputs.push(Output {
                path: app.join(folder).join(&name),
                contents: bytes.clone(),
                text: false,
            });
        }
    }

    // The rest of the templates, as they are.
    let files = crate::fingerprint::git_files(template, &["ios".into(), "android".into()])
        .ok_or_else(|| format!("{} isn't a git checkout of Cheetah", template.display()))?;
    let mut copied: Vec<String> = files
        .into_iter()
        .filter(|file| {
            let path = app.join(file);
            !outputs.iter().any(|output| output.path == path)
        })
        .collect();
    copied.sort();
    copied.dedup();
    let mut removed = Vec::new();
    for platform in ["ios", "android"] {
        let prefix = format!("{platform}/");
        let manifest_path = app.join(platform).join(MANIFEST);
        if let Ok(previous) = std::fs::read_to_string(&manifest_path) {
            for old in previous.lines().filter(|line| !line.is_empty() && !line.starts_with('#')) {
                let file = format!("{prefix}{old}");
                let path = app.join(&file);
                // Copied before, written now (the app's own icon over the
                // template's): it stays.
                let written = outputs.iter().any(|output| output.path == path);
                if !copied.contains(&file) && !written {
                    removed.push(path);
                }
            }
        }
        let mut manifest =
            String::from("# Generated by `cheetah prebuild`: the template files it copied.\n");
        for file in copied.iter().filter_map(|file| file.strip_prefix(&prefix)) {
            manifest.push_str(file);
            manifest.push('\n');
        }
        outputs.push(text(manifest_path, manifest));
    }
    for file in copied {
        let bytes = std::fs::read(template.join(&file))
            .map_err(|error| format!("cannot read {file}: {error}"))?;
        outputs.push(Output {
            path: app.join(&file),
            contents: bytes,
            text: false,
        });
    }
    // This machine's SDK path and keys: never in git, so seed them from the
    // framework checkout's until the app has its own.
    let local = app.join("android/local.properties");
    if !local.exists() {
        if let Ok(bytes) = std::fs::read(template.join("android/local.properties")) {
            outputs.push(Output {
                path: local,
                contents: bytes,
                text: false,
            });
        }
    }
    removed.retain(|path| path.is_file());
    Ok(Plan { outputs, removed })
}

/// What writing `output` puts on disk: text keeps the line endings the
/// file already has (Windows checkouts use CRLF).
fn on_disk(output: &Output, current: Option<&[u8]>) -> Vec<u8> {
    let crlf = current.is_some_and(|bytes| bytes.windows(2).any(|w| w == b"\r\n"));
    if output.text && crlf {
        String::from_utf8_lossy(&output.contents)
            .replace("\r\n", "\n")
            .replace('\n', "\r\n")
            .into_bytes()
    } else {
        output.contents.clone()
    }
}

/// The files writing the plan would change or remove.
pub fn stale(plan: &Plan) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = plan
        .outputs
        .iter()
        .filter(|output| {
            let current = std::fs::read(&output.path).ok();
            current.as_deref() != Some(on_disk(output, current.as_deref()).as_slice())
        })
        .map(|output| output.path.clone())
        .collect();
    paths.extend(plan.removed.iter().cloned());
    paths
}

/// Write the plan; returns the files that changed (written or removed).
pub fn write(plan: &Plan) -> Result<Vec<PathBuf>, String> {
    let mut changed = Vec::new();
    for output in &plan.outputs {
        let current = std::fs::read(&output.path).ok();
        let contents = on_disk(output, current.as_deref());
        if current.as_deref() == Some(contents.as_slice()) {
            continue;
        }
        if let Some(parent) = output.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&output.path, contents)
            .map_err(|e| format!("{}: {e}", output.path.display()))?;
        changed.push(output.path.clone());
    }
    for path in &plan.removed {
        std::fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
        changed.push(path.clone());
    }
    // The generated gradlew must stay runnable.
    #[cfg(unix)]
    for output in &plan.outputs {
        use std::os::unix::fs::PermissionsExt;
        if output.path.file_name().is_some_and(|name| name == "gradlew") {
            let _ = std::fs::set_permissions(&output.path, std::fs::Permissions::from_mode(0o755));
        }
    }
    Ok(changed)
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path)
        .map(|text| text.replace("\r\n", "\n"))
        .map_err(|error| format!("cannot read {}: {error}", path.display()))
}

/// Replace the lines between the `cheetah:<name>:begin` and `:end` marker
/// lines with `body`, indented like the begin marker.
pub fn replace_block(text: &str, name: &str, body: &[String]) -> Result<String, String> {
    let begin = format!("cheetah:{name}:begin");
    let end = format!("cheetah:{name}:end");
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|line| line.contains(&begin))
        .ok_or_else(|| format!("missing `{begin}` marker"))?;
    let stop = lines[start..]
        .iter()
        .position(|line| line.contains(&end))
        .map(|offset| start + offset)
        .ok_or_else(|| format!("missing `{end}` marker"))?;
    let indent: String = lines[start]
        .chars()
        .take_while(|c| c.is_whitespace())
        .collect();
    let mut out: Vec<String> = lines[..=start].iter().map(|l| l.to_string()).collect();
    out.extend(body.iter().map(|line| format!("{indent}{line}")));
    out.extend(lines[stop..].iter().map(|l| l.to_string()));
    let mut joined = out.join("\n");
    if text.ends_with('\n') {
        joined.push('\n');
    }
    Ok(joined)
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn ios_settings(config: &AppConfig, dev: bool) -> Vec<String> {
    let (suffix, name_suffix) = if dev { (".dev", " Dev") } else { ("", "") };
    let mut lines = vec![
        format!(
            "PRODUCT_BUNDLE_IDENTIFIER: {}{suffix}",
            config.ios_bundle_id
        ),
        format!("MARKETING_VERSION: {}", quoted(&config.version)),
        format!("CURRENT_PROJECT_VERSION: \"{}\"", config.build),
        format!("CHEETAH_DEFAULT_APP: {}", config.runtime_app()),
        format!(
            "CHEETAH_DISPLAY_NAME: {}",
            quoted(&format!("{}{name_suffix}", config.name))
        ),
        "CODE_SIGN_ENTITLEMENTS: Cheetah/Generated/Cheetah.entitlements".into(),
    ];
    if dev {
        lines.push(
            "SWIFT_ACTIVE_COMPILATION_CONDITIONS: \"$(inherited) CHEETAH_DEV_CLIENT\"".into(),
        );
    }
    lines
}

fn ios_sources(native: &Path) -> Vec<String> {
    if native.join("ios").is_dir() {
        vec![format!("- path: {}", relative_from(Path::new("ios"), "ios"))]
    } else {
        Vec::new()
    }
}

/// The app's `native/<platform>` as seen from `from`, a folder of the app's
/// generated project (`ios`, `android/app`).
fn relative_from(from: &Path, platform: &str) -> String {
    let ups = "../".repeat(from.components().count());
    format!("{ups}native/{platform}")
}

fn plist_permissions(config: &AppConfig) -> Vec<String> {
    let mut lines = Vec::new();
    // `microphone` and `speech` both need the microphone string: once.
    let mut written = std::collections::HashSet::new();
    for permission in PERMISSIONS {
        if let Some(reason) = config.permissions.get(permission.key) {
            for key in permission.ios {
                if !written.insert(*key) {
                    continue;
                }
                lines.push(format!("<key>{key}</key>"));
                lines.push(format!("<string>{}</string>", xml(reason)));
            }
        }
    }
    if config.capabilities.push || config.permissions.contains_key("notifications") {
        lines.push("<key>UIBackgroundModes</key>".into());
        lines.push("<array>".into());
        lines.push("    <string>remote-notification</string>".into());
        lines.push("</array>".into());
    }
    lines
}

fn plist_schemes(config: &AppConfig) -> Vec<String> {
    let Some(scheme) = &config.scheme else {
        return Vec::new();
    };
    vec![
        "<dict>".into(),
        "    <key>CFBundleURLName</key>".into(),
        "    <string>$(PRODUCT_BUNDLE_IDENTIFIER)</string>".into(),
        "    <key>CFBundleURLSchemes</key>".into(),
        "    <array>".into(),
        format!("        <string>{}</string>", xml(scheme)),
        "    </array>".into(),
        "</dict>".into(),
    ]
}

/// The images in the app's `images` folder (name, bytes), sorted. Only
/// image files; a missing folder is an error, an empty one isn't.
fn app_images(config: &AppConfig, app: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let Some(folder) = &config.images else {
        return Ok(Vec::new());
    };
    let dir = app.join(folder);
    let entries = std::fs::read_dir(&dir).map_err(|error| format!("images {}: {error}", dir.display()))?;
    let mut images = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let image = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif"));
        if !path.is_file() || !image {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let bytes = std::fs::read(&path).map_err(|error| format!("image {}: {error}", path.display()))?;
        images.push((name, bytes));
    }
    images.sort();
    Ok(images)
}

const ANDROID_GENERATED: &str = "<!-- Generated by `cheetah prebuild` from cheetah.toml (icon, splash, launch_background). -->";

/// The app's icon and launch look on Android, from the same `icon`,
/// `splash` and `launch_background` as iOS:
///
/// - the launcher icon: adaptive (Android 8+), the icon inset to the 72dp
///   every mask shows whole, over the launch color; the icon itself before;
/// - the launch: Android 12+ draws its own splash (`Cheetah.Launch` in
///   values-v31) with the logo at the size iOS shows it (a third of its
///   pixels, in dp); before, the window background is the color with the
///   logo centred.
///
/// Without an icon the launcher shows Android's default; without a splash,
/// the launch is the color (and Android 12+ puts the icon on it).
fn android_brand(config: &AppConfig, app: &Path) -> Result<Vec<Output>, String> {
    let res = app.join("android/app/src/main/res");
    let color = format!("#{}", launch_hex(config)?);
    let mut outputs = Vec::new();
    let mut file = |path: &str, contents: Vec<u8>, text: bool| {
        outputs.push(Output { path: res.join(path), contents, text });
    };

    let icon_alias = if let Some(icon) = &config.icon {
        file("drawable-nodpi/cheetah_icon.png", app_icon(&app.join(icon))?, false);
        file(
            "mipmap-anydpi-v26/ic_launcher.xml",
            format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n{ANDROID_GENERATED}\n\
                 <adaptive-icon xmlns:android=\"http://schemas.android.com/apk/res/android\">\n    \
                 <background android:drawable=\"@color/cheetah_launch_background\" />\n    \
                 <foreground>\n        \
                 <inset android:drawable=\"@drawable/cheetah_icon\" android:inset=\"18dp\" />\n    \
                 </foreground>\n</adaptive-icon>\n"
            )
            .into_bytes(),
            true,
        );
        "@drawable/cheetah_icon"
    } else {
        "@android:drawable/sym_def_app_icon"
    };

    // The logo, centred at a third of its pixels in dp.
    let logo = match &config.splash {
        Some(splash) => {
            let path = app.join(splash);
            let bytes = std::fs::read(&path).map_err(|error| format!("splash {}: {error}", path.display()))?;
            let (width, height, _) =
                png_info(&bytes).ok_or_else(|| format!("splash {} isn't a PNG", path.display()))?;
            file("drawable-nodpi/cheetah_splash.png", bytes, false);
            let item = format!(
                "    <item android:gravity=\"center\" android:width=\"{}dp\" android:height=\"{}dp\" \
                 android:drawable=\"@drawable/cheetah_splash\" />\n",
                (width as f32 / 3.0).round(),
                (height as f32 / 3.0).round()
            );
            // Android 12's splash icon: 288dp, of which the middle 192dp show.
            file(
                "drawable/cheetah_splash_icon.xml",
                format!(
                    "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n{ANDROID_GENERATED}\n\
                     <layer-list xmlns:android=\"http://schemas.android.com/apk/res/android\">\n    \
                     <item android:width=\"288dp\" android:height=\"288dp\">\n        \
                     <shape><solid android:color=\"@android:color/transparent\" /></shape>\n    \
                     </item>\n{item}</layer-list>\n"
                )
                .into_bytes(),
                true,
            );
            item
        }
        None => String::new(),
    };
    file(
        "drawable/cheetah_launch.xml",
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n{ANDROID_GENERATED}\n\
             <layer-list xmlns:android=\"http://schemas.android.com/apk/res/android\">\n    \
             <item android:drawable=\"@color/cheetah_launch_background\" />\n{logo}</layer-list>\n"
        )
        .into_bytes(),
        true,
    );

    let base = "        <item name=\"android:windowBackground\">@drawable/cheetah_launch</item>\n";
    file(
        "values/cheetah_brand.xml",
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n{ANDROID_GENERATED}\n<resources>\n    \
             <color name=\"cheetah_launch_background\">{color}</color>\n    \
             <item name=\"ic_launcher\" type=\"mipmap\">{icon_alias}</item>\n    \
             <style name=\"Cheetah.Launch\" parent=\"android:Theme.Material.NoActionBar\">\n{base}    \
             </style>\n</resources>\n"
        )
        .into_bytes(),
        true,
    );
    let splash_icon = if config.splash.is_some() {
        "        <item name=\"android:windowSplashScreenAnimatedIcon\">@drawable/cheetah_splash_icon</item>\n"
    } else {
        ""
    };
    file(
        "values-v31/cheetah_brand.xml",
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n{ANDROID_GENERATED}\n<resources>\n    \
             <style name=\"Cheetah.Launch\" parent=\"android:Theme.Material.NoActionBar\">\n{base}        \
             <item name=\"android:windowSplashScreenBackground\">@color/cheetah_launch_background</item>\n\
             {splash_icon}    </style>\n</resources>\n"
        )
        .into_bytes(),
        true,
    );
    Ok(outputs)
}

/// The launch logo, drawn at a third of its pixels in points (one 3x image;
/// 2x devices scale it down).
const LAUNCH_LOGO_SET: &str = "{\n  \"images\" : [\n    {\n      \"filename\" : \"splash@3x.png\",\n      \"idiom\" : \"universal\",\n      \"scale\" : \"3x\"\n    }\n  ],\n  \"info\" : {\n    \"author\" : \"cheetah prebuild\",\n    \"version\" : 1\n  }\n}\n";

/// UILaunchScreen's image, when the app has a splash logo.
fn plist_launch(config: &AppConfig) -> Vec<String> {
    if config.splash.is_none() {
        return Vec::new();
    }
    vec!["<key>UIImageName</key>".into(), "<string>LaunchLogo</string>".into()]
}

/// A PNG's width, height and color type, from its header.
fn png_info(bytes: &[u8]) -> Option<(u32, u32, u8)> {
    if bytes.len() < 26 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let number = |at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    Some((number(16), number(20), bytes[25]))
}

/// The app icon's bytes, once it's the PNG App Store Connect accepts.
fn app_icon(file: &Path) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(file).map_err(|error| format!("icon {}: {error}", file.display()))?;
    let (width, height, color) =
        png_info(&bytes).ok_or_else(|| format!("icon {} isn't a PNG", file.display()))?;
    if (width, height) != (1024, 1024) {
        return Err(format!("icon {} is {width}x{height}; it must be 1024x1024", file.display()));
    }
    // Color types 4 and 6 carry alpha, which the App Store rejects.
    if color == 4 || color == 6 {
        return Err(format!("icon {} has transparency; the App Store needs it opaque", file.display()));
    }
    Ok(bytes)
}

/// `launch_background`'s six hex digits (default black), checked.
fn launch_hex(config: &AppConfig) -> Result<String, String> {
    let hex = config.launch_background.as_deref().unwrap_or("#000000");
    let digits = hex.trim_start_matches('#');
    if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("launch_background {hex:?} isn't #rrggbb"));
    }
    Ok(digits.to_ascii_lowercase())
}

/// The launch screen's color (Info.plist's UILaunchScreen names it).
fn launch_color(config: &AppConfig) -> Result<String, String> {
    let digits = launch_hex(config)?;
    let channel = |i: usize| format!("0x{}", digits[i..i + 2].to_ascii_uppercase());
    Ok(format!(
        "{{\n  \"colors\" : [\n    {{\n      \"color\" : {{\n        \"color-space\" : \"srgb\",\n        \"components\" : {{\n          \"alpha\" : \"1.000\",\n          \"blue\" : \"{}\",\n          \"green\" : \"{}\",\n          \"red\" : \"{}\"\n        }}\n      }},\n      \"idiom\" : \"universal\"\n    }}\n  ],\n  \"info\" : {{\n    \"author\" : \"cheetah prebuild\",\n    \"version\" : 1\n  }}\n}}\n",
        channel(4),
        channel(2),
        channel(0),
    ))
}

fn entitlements(config: &AppConfig) -> String {
    let mut body = String::new();
    if !config.links.is_empty() {
        body.push_str("    <key>com.apple.developer.associated-domains</key>\n    <array>\n");
        for domain in &config.links {
            body.push_str(&format!(
                "        <string>applinks:{}</string>\n",
                xml(domain)
            ));
        }
        body.push_str("    </array>\n");
    }
    if config.capabilities.push {
        body.push_str("    <key>aps-environment</key>\n    <string>development</string>\n");
    }
    if config.capabilities.apple_sign_in {
        body.push_str(
            "    <key>com.apple.developer.applesignin</key>\n    <array>\n        <string>Default</string>\n    </array>\n",
        );
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!-- Generated by `cheetah prebuild` from the app's cheetah.toml. Do not edit. -->\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n{body}</dict>\n</plist>\n"
    )
}

fn swift_modules(config: &AppConfig) -> String {
    let list = |kind: &str| -> String {
        let names: Vec<String> = config
            .modules
            .iter()
            .filter(|module| module.kind == kind)
            .filter_map(|module| module.ios.as_ref().map(|class| format!("{class}.self")))
            .collect();
        names.join(", ")
    };
    format!(
        "// Generated by `cheetah prebuild` from the app's cheetah.toml. Do not edit.\n\n\
         enum GeneratedModules {{\n    \
         static let apis: [CheetahApiModule.Type] = [{}]\n    \
         static let views: [CheetahViewModule.Type] = [{}]\n}}\n",
        list("api"),
        list("view"),
    )
}

fn kotlin_class(class: &str) -> String {
    if class.contains('.') {
        class.to_string()
    } else {
        format!("com.example.rustui.{class}")
    }
}

fn kotlin_modules(config: &AppConfig) -> String {
    let mut apis = Vec::new();
    let mut views = Vec::new();
    for module in &config.modules {
        let Some(class) = &module.android else {
            continue;
        };
        let class = kotlin_class(class);
        if module.kind == "view" {
            views.push(format!(
                "        ViewModuleSpec(\"{}\") {{ context, host -> {class}(context, host) }},",
                module.name
            ));
        } else {
            apis.push(format!(
                "        ApiModuleSpec(\"{}\") {{ {class}(it) }},",
                module.name
            ));
        }
    }
    let list = |items: &[String]| {
        if items.is_empty() {
            "listOf()".to_string()
        } else {
            format!("listOf(\n{}\n    )", items.join("\n"))
        }
    };
    format!(
        "// Generated by `cheetah prebuild` from the app's cheetah.toml. Do not edit.\n\
         package com.example.rustui\n\n\
         object GeneratedModules {{\n    \
         val apis: List<ApiModuleSpec> = {}\n    \
         val views: List<ViewModuleSpec> = {}\n}}\n",
        list(&apis),
        list(&views),
    )
}

fn android_properties(config: &AppConfig, native: &Path) -> String {
    let source = if native.join("android").is_dir() {
        relative_from(Path::new("android/app"), "android")
    } else {
        String::new()
    };
    // `\` and non-ASCII are escaped the .properties way.
    let escape = |text: &str| -> String {
        text.chars()
            .map(|c| match c {
                '\\' => "\\\\".to_string(),
                c if c.is_ascii() => c.to_string(),
                c => format!("\\u{:04x}", c as u32),
            })
            .collect()
    };
    format!(
        "# Generated by `cheetah prebuild` from the app's cheetah.toml. Do not edit.\n\
         applicationId={}\nversionName={}\nversionCode={}\nappName={}\nscheme={}\ndefaultApp={}\nnativeSource={}\n",
        config.android_package,
        escape(&config.version),
        config.build,
        escape(&config.name),
        config.scheme.as_deref().unwrap_or(""),
        escape(config.runtime_app()),
        source,
    )
}

fn android_permissions(config: &AppConfig) -> Vec<String> {
    let mut lines = Vec::new();
    let mut written = std::collections::HashSet::new();
    for permission in PERMISSIONS {
        let wanted = config.permissions.contains_key(permission.key)
            || (permission.key == "notifications" && config.capabilities.push);
        if wanted {
            for name in permission.android {
                if !written.insert(*name) {
                    continue;
                }
                lines.push(format!("<uses-permission android:name=\"{name}\" />"));
            }
        }
    }
    lines
}

fn android_links(config: &AppConfig) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(scheme) = &config.scheme {
        lines.extend([
            "<intent-filter>".to_string(),
            "    <action android:name=\"android.intent.action.VIEW\" />".into(),
            "    <category android:name=\"android.intent.category.DEFAULT\" />".into(),
            "    <category android:name=\"android.intent.category.BROWSABLE\" />".into(),
            format!("    <data android:scheme=\"{}\" />", xml(scheme)),
            "</intent-filter>".into(),
        ]);
    }
    for domain in &config.links {
        lines.extend([
            "<intent-filter android:autoVerify=\"true\">".to_string(),
            "    <action android:name=\"android.intent.action.VIEW\" />".into(),
            "    <category android:name=\"android.intent.category.DEFAULT\" />".into(),
            "    <category android:name=\"android.intent.category.BROWSABLE\" />".into(),
            format!(
                "    <data android:scheme=\"https\" android:host=\"{}\" />",
                xml(domain)
            ),
            "</intent-filter>".into(),
        ]);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> AppConfig {
        AppConfig::parse(
            r#"
name = "Night & Day"
scheme = "nightshade"
links = ["nightshade.app"]
ios_bundle_id = "com.nightshade.cheetah"
android_package = "com.example.rustui"
app = "nightshade"
[permissions]
location = "Show nearby places."
camera = "Scan menus."
[capabilities]
push = true
[[modules]]
name = "weather"
ios = "WeatherModule"
android = "WeatherModule"
[[modules]]
name = "chart"
kind = "view"
ios = "ChartView"
android = "com.nightshade.ChartView"
"#,
        )
        .unwrap()
    }

    #[test]
    fn blocks_are_replaced_in_place_with_indentation() {
        let text = "a:\n  # cheetah:x:begin\n  old: 1\n  # cheetah:x:end\nb: 2\n";
        let out = replace_block(text, "x", &["new: 2".into(), "more: 3".into()]).unwrap();
        assert_eq!(
            out,
            "a:\n  # cheetah:x:begin\n  new: 2\n  more: 3\n  # cheetah:x:end\nb: 2\n"
        );
        assert_eq!(
            replace_block(&out, "x", &["new: 2".into(), "more: 3".into()]).unwrap(),
            out,
            "idempotent"
        );
        assert!(replace_block(text, "y", &[])
            .unwrap_err()
            .contains("missing"));
    }

    #[test]
    fn launch_color_is_checked() {
        let mut config = config();
        assert!(launch_color(&config).unwrap().contains("\"red\" : \"0x00\""));
        config.launch_background = Some("#0b0b0f".into());
        let color = launch_color(&config).unwrap();
        assert!(color.contains("\"red\" : \"0x0B\"") && color.contains("\"blue\" : \"0x0F\""));
        config.launch_background = Some("dark".into());
        assert!(launch_color(&config).is_err());
    }

    #[test]
    fn ios_output() {
        let config = config();
        let dev = ios_settings(&config, true).join("\n");
        assert!(dev.contains("PRODUCT_BUNDLE_IDENTIFIER: com.nightshade.cheetah.dev"));
        assert!(dev.contains("CHEETAH_DISPLAY_NAME: \"Night & Day Dev\""));
        assert!(dev.contains("CHEETAH_DEV_CLIENT"));
        assert!(!ios_settings(&config, false)
            .join("\n")
            .contains("CHEETAH_DEV_CLIENT"));
        let plist = plist_permissions(&config).join("\n");
        assert!(plist.contains("<key>NSCameraUsageDescription</key>"));
        assert!(plist.contains("remote-notification"));
        assert!(plist_schemes(&config)
            .join("\n")
            .contains("<string>nightshade</string>"));
        let entitlements = entitlements(&config);
        assert!(
            entitlements.contains("applinks:nightshade.app")
                && entitlements.contains("aps-environment")
        );
        assert!(
            swift_modules(&config).contains("apis: [CheetahApiModule.Type] = [WeatherModule.self]")
        );
        assert!(
            swift_modules(&config).contains("views: [CheetahViewModule.Type] = [ChartView.self]")
        );
    }

    #[test]
    fn android_output() {
        let config = config();
        let kotlin = kotlin_modules(&config);
        assert!(
            kotlin.contains("ApiModuleSpec(\"weather\") { com.example.rustui.WeatherModule(it) }")
        );
        assert!(kotlin.contains("ViewModuleSpec(\"chart\") { context, host -> com.nightshade.ChartView(context, host) }"));
        let permissions = android_permissions(&config).join("\n");
        assert!(permissions.contains("CAMERA") && permissions.contains("POST_NOTIFICATIONS"));
        let links = android_links(&config).join("\n");
        assert!(links.contains("android:scheme=\"nightshade\"") && links.contains("autoVerify"));
        let properties = android_properties(&config, Path::new("/nope"));
        assert!(
            properties.contains("appName=Night & Day\n") && properties.contains("nativeSource=\n")
        );
    }

    #[test]
    fn generates_an_apps_native_projects_from_the_templates() {
        let framework = crate::repo_root();
        let dir = std::env::temp_dir().join(format!("cheetah-prebuild-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("cheetah.toml"),
            "name = \"Demo\"
scheme = \"demo\"
ios_bundle_id = \"com.example.demo\"
android_package = \"com.example.demo\"
",
        )
        .unwrap();
        let runtime = framework.join("crates/runtime").to_string_lossy().replace('\\', "/");
        std::fs::write(
            dir.join("Cargo.toml"),
            format!("[package]
name = \"demo\"

[dependencies]
runtime = {{ path = \"{runtime}\" }}
"),
        )
        .unwrap();
        let project = Project::at(&dir).unwrap();

        let plan = plan(&project, false).unwrap();
        assert!(!stale(&plan).is_empty());
        write(&plan).unwrap();
        let project_yml = std::fs::read_to_string(dir.join("ios/project.yml")).unwrap();
        assert!(project_yml.contains("PRODUCT_BUNDLE_IDENTIFIER: com.example.demo"));
        assert!(project_yml.contains("CHEETAH_DEFAULT_APP: "));
        assert!(!project_yml.contains("CheetahUITests"), "the framework's tests stay out");
        assert!(dir.join("ios/Cheetah/RustHost.swift").is_file(), "the host is copied");
        assert!(!dir.join("ios/CheetahUITests").exists() && !dir.join("ios/build-rust.sh").exists());
        assert!(dir.join("android/gradlew").is_file());
        let properties = std::fs::read_to_string(dir.join("android/app/cheetah.properties")).unwrap();
        assert!(properties.contains("applicationId=com.example.demo") && properties.contains("defaultApp="));

        // Generated again: nothing to do, and a file the template dropped goes.
        assert!(stale(&super::plan(&project, false).unwrap()).is_empty());
        let manifest = dir.join("ios").join(MANIFEST);
        let listed = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, format!("{listed}Cheetah/Gone.swift
")).unwrap();
        std::fs::write(dir.join("ios/Cheetah/Gone.swift"), "").unwrap();
        let again = super::plan(&project, false).unwrap();
        assert_eq!(again.removed, vec![dir.join("ios/Cheetah/Gone.swift")]);
        write(&again).unwrap();
        assert!(!dir.join("ios/Cheetah/Gone.swift").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A PNG's signature and header: all prebuild reads of one.
    fn png(width: u32, height: u32, color: u8) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes.extend([8, color, 0, 0, 0]);
        bytes
    }

    #[test]
    fn an_apps_icon_and_launch_logo_replace_the_templates() {
        let framework = crate::repo_root();
        let dir = std::env::temp_dir().join(format!("cheetah-brand-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        let ids = "ios_bundle_id = \"com.example.demo\"\nandroid_package = \"com.example.demo\"\n";
        let runtime = framework.join("crates/runtime").to_string_lossy().replace('\\', "/");
        std::fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname = \"demo\"\n\n[dependencies]\nruntime = {{ path = \"{runtime}\" }}\n"),
        )
        .unwrap();
        let icon = png(1024, 1024, 2);
        std::fs::write(dir.join("assets/icon.png"), &icon).unwrap();
        std::fs::write(dir.join("assets/splash@3x.png"), png(390, 285, 6)).unwrap();
        let logo = png(288, 210, 6);
        std::fs::create_dir_all(dir.join("assets/images")).unwrap();
        std::fs::write(dir.join("assets/images/logo.png"), &logo).unwrap();
        std::fs::write(dir.join("assets/images/notes.txt"), "not an image").unwrap();

        // First with the template's icon, then the app's own: the earlier
        // run copied the template's there, which mustn't take the app's away.
        std::fs::write(dir.join("cheetah.toml"), format!("name = \"Demo\"\n{ids}")).unwrap();
        write(&plan(&Project::at(&dir).unwrap(), false).unwrap()).unwrap();
        std::fs::write(
            dir.join("cheetah.toml"),
            format!(
                "name = \"Demo\"\nicon = \"assets/icon.png\"\nsplash = \"assets/splash@3x.png\"\n\
                 images = \"assets/images\"\n{ids}"
            ),
        )
        .unwrap();
        let project = Project::at(&dir).unwrap();
        write(&plan(&project, false).unwrap()).unwrap();
        let assets = dir.join("ios/Cheetah/Assets.xcassets");
        assert_eq!(std::fs::read(assets.join("AppIcon.appiconset/AppIcon-1024.png")).unwrap(), icon);
        assert!(assets.join("LaunchLogo.imageset/splash@3x.png").is_file());
        let set = std::fs::read_to_string(assets.join("LaunchLogo.imageset/Contents.json")).unwrap();
        assert!(set.contains("\"scale\" : \"3x\""));
        let plist = std::fs::read_to_string(dir.join("ios/Cheetah/Info.plist")).unwrap();
        assert!(plist.contains("<key>UIImageName</key>") && plist.contains("<string>LaunchLogo</string>"));

        // Android: the adaptive icon, the logo on the launch, Android 12's splash.
        let res = dir.join("android/app/src/main/res");
        assert_eq!(std::fs::read(res.join("drawable-nodpi/cheetah_icon.png")).unwrap(), icon);
        let adaptive = std::fs::read_to_string(res.join("mipmap-anydpi-v26/ic_launcher.xml")).unwrap();
        assert!(adaptive.contains("@drawable/cheetah_icon") && adaptive.contains("android:inset=\"18dp\""));
        let values = std::fs::read_to_string(res.join("values/cheetah_brand.xml")).unwrap();
        assert!(values.contains(">@drawable/cheetah_icon<") && values.contains("#000000"));
        let launch = std::fs::read_to_string(res.join("drawable/cheetah_launch.xml")).unwrap();
        assert!(launch.contains("android:width=\"130dp\" android:height=\"95dp\""), "390x285 px at 3x");
        let v31 = std::fs::read_to_string(res.join("values-v31/cheetah_brand.xml")).unwrap();
        assert!(v31.contains("windowSplashScreenAnimatedIcon") && v31.contains("windowSplashScreenBackground"));

        // The app's images, where `asset://logo.png` finds them on each.
        assert_eq!(std::fs::read(dir.join("ios/Cheetah/Assets/logo.png")).unwrap(), logo);
        assert_eq!(std::fs::read(dir.join("android/app/src/main/assets/logo.png")).unwrap(), logo);
        assert!(!dir.join("ios/Cheetah/Assets/notes.txt").exists(), "images only");

        // The App Store's rules for the icon, checked before a build finds out.
        std::fs::write(dir.join("assets/icon.png"), png(1024, 1024, 6)).unwrap();
        assert!(plan(&project, false).err().unwrap().contains("transparency"));
        std::fs::write(dir.join("assets/icon.png"), png(512, 512, 2)).unwrap();
        assert!(plan(&project, false).err().unwrap().contains("1024x1024"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_a_splash_the_launch_screen_is_its_color() {
        let config: AppConfig = toml::from_str(
            "name = \"Demo\"\nios_bundle_id = \"com.example.demo\"\nandroid_package = \"com.example.demo\"\n",
        )
        .unwrap();
        assert!(plist_launch(&config).is_empty());
        // Android: its default icon, and the launch is the color.
        let outputs = android_brand(&config, Path::new("app")).unwrap();
        let file = |name: &str| outputs.iter().find(|o| o.path.ends_with(name)).map(|o| String::from_utf8_lossy(&o.contents).to_string());
        assert!(file("values/cheetah_brand.xml").unwrap().contains("@android:drawable/sym_def_app_icon"));
        assert!(!file("drawable/cheetah_launch.xml").unwrap().contains("cheetah_splash"));
        assert!(file("mipmap-anydpi-v26/ic_launcher.xml").is_none());
    }
}
