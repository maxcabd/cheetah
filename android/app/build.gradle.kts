import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// App identity from the app's cheetah.toml, written by `cheetah prebuild`.
val cheetahApp = Properties().apply {
    val file = project.file("cheetah.properties")
    if (file.exists()) {
        file.inputStream().use { load(it) }
    }
}

// Supply MAPS_API_KEY in android/local.properties for a native Google map.
// Without it the map leaf renders a development placeholder.
val mapsApiKey: String = run {
    val properties = Properties()
    val file = rootProject.file("local.properties")
    if (file.exists()) {
        file.inputStream().use { properties.load(it) }
    }
    (
        properties.getProperty("MAPS_API_KEY")
            ?: System.getenv("MAPS_API_KEY")
            ?: ""
    ).trim()
}

android {
    namespace = "com.example.rustui"
    compileSdk = 35

    defaultConfig {
        applicationId = cheetahApp.getProperty("applicationId", "com.example.rustui")
        minSdk = 24
        targetSdk = 34
        versionCode = cheetahApp.getProperty("versionCode", "1").toInt()
        versionName = cheetahApp.getProperty("versionName", "0.1")
        resValue("string", "cheetah_app_name", cheetahApp.getProperty("appName", "Cheetah"))
        buildConfigField("String", "APP_SCHEME", "\"${cheetahApp.getProperty("scheme", "")}\"")
        buildConfigField("String", "DEFAULT_APP", "\"${cheetahApp.getProperty("defaultApp", "chat")}\"")

        manifestPlaceholders["MAPS_API_KEY"] = mapsApiKey
        buildConfigField("String", "MAPS_API_KEY", "\"$mapsApiKey\"")
        // Native code version (`cheetah fingerprint android`), set by
        // `cheetah build android --dev`; the dev server compares it with the
        // checkout to say when a new dev build is needed.
        val nativeFingerprint = System.getenv("CHEETAH_NATIVE_FINGERPRINT") ?: "unknown"
        buildConfigField("String", "NATIVE_FINGERPRINT", "\"$nativeFingerprint\"")

        ndk {
            abiFilters += listOf("x86_64", "arm64-v8a")
        }
    }

    buildFeatures {
        buildConfig = true
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // Local benchmarking only. Use a real keystore for distribution.
            signingConfig = signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    // The app's own native modules (<app>/native/android).
    cheetahApp.getProperty("nativeSource", "").takeIf { it.isNotEmpty() }?.let { source ->
        sourceSets["main"].java.srcDir(source)
    }
}

dependencies {
    implementation("com.google.android.gms:play-services-maps:20.1.0")
    implementation("com.google.android.material:material:1.12.0")
    // Keyless fallback used when MAPS_API_KEY is absent.
    implementation("org.maplibre.gl:android-sdk:11.13.5")
    // FileProvider for camera capture and file sharing.
    implementation("androidx.core:core:1.13.1")
    // In-app purchases (purchases module).
    implementation("com.android.billingclient:billing:7.1.1")
    // WebSocket client for the dev server link (debug builds only).
    debugImplementation("com.squareup.okhttp3:okhttp:4.12.0")
}
