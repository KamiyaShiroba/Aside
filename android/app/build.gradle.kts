import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

android {
    namespace = "dev.aside.client"
    compileSdk {
        version = release(37) { minorApiLevel = 1 }
    }
    ndkVersion = "30.0.16248370"

    defaultConfig {
        applicationId = "dev.aside.client"
        minSdk = 26
        targetSdk = 37
        versionCode = 1
        versionName = "1.0.0"
        ndk { abiFilters += listOf("arm64-v8a") }
    }

    signingConfigs {
        val ksPropsFile = rootProject.file("keystore.properties")
        if (ksPropsFile.exists()) {
            val ksProps = Properties().apply { ksPropsFile.inputStream().use { load(it) } }
            create("release") {
                storeFile = rootProject.file(ksProps.getProperty("storeFile"))
                storePassword = ksProps.getProperty("storePassword")
                keyAlias = ksProps.getProperty("keyAlias")
                keyPassword = ksProps.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // Uses android/keystore.properties when present; falls back to debug signing for dev builds.
            signingConfig = signingConfigs.findByName("release") ?: signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures { compose = true }
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2026.12.00")
    implementation(composeBom)
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-extended")
    implementation("androidx.compose.ui:ui-tooling-preview")
    debugImplementation("androidx.compose.ui:ui-tooling")
    implementation("androidx.activity:activity-compose:1.13.0")
    implementation("androidx.core:core-ktx:1.19.1")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.11.1")
    // QR pairing: CameraX + ZXing (no Google Play services needed)
    implementation("androidx.camera:camera-camera2:1.7.0")
    implementation("androidx.camera:camera-lifecycle:1.7.0")
    implementation("androidx.camera:camera-view:1.7.0")
    implementation("com.google.zxing:core:3.5.4")
}

// Rust core (host/crates/aside-client) -> src/main/jniLibs/arm64-v8a/libaside_client.so
val cargoBuild = tasks.register<Exec>("cargoBuild") {
    val hostDir = rootProject.file("../host")
    workingDir = hostDir
    // Always optimized: the core decrypts, repairs and reassembles 100+ Mbit/s of video in real
    // time, which an unoptimized build can't keep up with (debug APKs included).
    commandLine(listOf("cargo", "ndk", "-t", "arm64-v8a", "-P", "26", "-o", file("src/main/jniLibs").absolutePath, "build", "-p", "aside-client", "--release"))
    // ARMv8 AES / PMULL instructions for AES-GCM (the RustCrypto crates use software otherwise).
    environment("CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS", "--cfg aes_armv8 --cfg polyval_armv8")
    val sdkDir = Properties().apply { rootProject.file("local.properties").takeIf { it.exists() }?.inputStream()?.use { load(it) } }
        .getProperty("sdk.dir") ?: System.getenv("ANDROID_HOME") ?: error("set sdk.dir in local.properties or ANDROID_HOME")
    environment("ANDROID_NDK_HOME", File(sdkDir, "ndk/${android.ndkVersion}").absolutePath)
}
tasks.named("preBuild") { dependsOn(cargoBuild) }
