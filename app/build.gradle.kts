import java.util.Properties

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
}

val rustWorkspaceDir = rootProject.file("rust-audio-core")
val jniLibsDir = file("src/main/jniLibs")
val uniffiOutDir = layout.buildDirectory.dir("generated/source/uniffi/main/java")

val keystorePropsFile = rootProject.file("keystore.properties")
val keystoreProps = Properties().apply {
    if (keystorePropsFile.exists()) {
        keystorePropsFile.inputStream().use { load(it) }
    }
}

android {
    namespace = "com.sonance.audioeditor"
    compileSdk = 35
    ndkVersion = "27.0.12077973"

    defaultConfig {
        applicationId = "com.zerocross.audioeditor"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "1.0.0"

        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    splits {
        abi {
            isEnable = true
            reset()
            include("arm64-v8a", "x86_64")
            isUniversalApk = true
        }
    }

    signingConfigs {
        create("release") {
            val envStore = System.getenv("ZEROCROSS_STORE_FILE")
            val propStore = keystoreProps.getProperty("storeFile")
            val resolvedStore = envStore ?: propStore
            if (resolvedStore != null) {
                storeFile = rootProject.file(resolvedStore)
                storePassword = System.getenv("ZEROCROSS_STORE_PASSWORD")
                    ?: keystoreProps.getProperty("storePassword")
                keyAlias = System.getenv("ZEROCROSS_KEY_ALIAS")
                    ?: keystoreProps.getProperty("keyAlias")
                keyPassword = System.getenv("ZEROCROSS_KEY_PASSWORD")
                    ?: keystoreProps.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            signingConfig = signingConfigs.getByName("release")
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro"
            )
        }
        debug {
            isMinifyEnabled = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    buildFeatures {
        compose = true
        buildConfig = true
    }

    sourceSets {
        getByName("main") {
            java.srcDir(uniffiOutDir)
            jniLibs.srcDir(jniLibsDir)
        }
    }

    packaging {
        resources {
            excludes += "/META-INF/{AL2.0,LGPL2.1}"
        }
        jniLibs {
            useLegacyPackaging = false
        }
    }
}

val sdkCmakeBin = File(System.getenv("ANDROID_HOME") ?: "${System.getProperty("user.home")}/Library/Android/sdk", "cmake/3.22.1/bin")
val cargoPath = File(System.getProperty("user.home"), ".cargo/bin")
val augmentedPath = listOfNotNull(
    cargoPath.takeIf { it.exists() }?.absolutePath,
    sdkCmakeBin.takeIf { it.exists() }?.absolutePath,
    System.getenv("PATH")
).joinToString(File.pathSeparator)

val buildRustHostForBindgen by tasks.registering(Exec::class) {
    workingDir = rustWorkspaceDir
    environment("PATH", augmentedPath)
    commandLine("cargo", "build", "-p", "audio-core", "--release")
    inputs.dir(file("../rust-audio-core/crates/audio-core/src"))
    inputs.file(file("../rust-audio-core/crates/audio-core/Cargo.toml"))
    inputs.file(file("../rust-audio-core/crates/audio-core/build.rs"))
    outputs.file(file("../rust-audio-core/target/release/libaudio_core.dylib"))
}

val generateUniffiBindings by tasks.registering(Exec::class) {
    dependsOn(buildRustHostForBindgen)
    workingDir = rustWorkspaceDir
    environment("PATH", augmentedPath)
    val outDirFile = uniffiOutDir.get().asFile
    doFirst {
        outDirFile.mkdirs()
    }
    val hostLib = if (System.getProperty("os.name").lowercase().contains("mac")) {
        file("../rust-audio-core/target/release/libaudio_core.dylib")
    } else {
        file("../rust-audio-core/target/release/libaudio_core.so")
    }
    commandLine(
        "cargo", "run", "-p", "uniffi-bindgen", "--",
        "generate",
        "--library", hostLib.absolutePath,
        "--language", "kotlin",
        "--out-dir", outDirFile.absolutePath
    )
    inputs.file(hostLib)
    outputs.dir(uniffiOutDir)
}

val buildRustAndroidLibs by tasks.registering(Exec::class) {
    workingDir = rustWorkspaceDir
    environment("PATH", augmentedPath)
    val androidHome = System.getenv("ANDROID_HOME") ?: "${System.getProperty("user.home")}/Library/Android/sdk"
    val ndkHome = System.getenv("ANDROID_NDK_HOME") ?: "$androidHome/ndk/27.0.12077973"
    environment("ANDROID_HOME", androidHome)
    environment("ANDROID_NDK_HOME", ndkHome)
    commandLine(
        "cargo", "ndk",
        "-t", "arm64-v8a",
        "-t", "x86_64",
        "--platform", "26",
        "-o", jniLibsDir.absolutePath,
        "build", "--release", "-p", "audio-core"
    )
    inputs.dir(file("../rust-audio-core/crates/audio-core/src"))
    inputs.file(file("../rust-audio-core/crates/audio-core/Cargo.toml"))
    inputs.file(file("../rust-audio-core/crates/audio-core/build.rs"))
    outputs.file(file("src/main/jniLibs/arm64-v8a/libaudio_core.so"))
    outputs.file(file("src/main/jniLibs/x86_64/libaudio_core.so"))
}

tasks.matching { it.name.startsWith("preBuild") }.configureEach {
    dependsOn(generateUniffiBindings)
    dependsOn(buildRustAndroidLibs)
}

dependencies {
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.lifecycle.runtime.ktx)
    implementation(libs.androidx.lifecycle.viewmodel.compose)
    implementation(libs.androidx.activity.compose)
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.ui)
    implementation(libs.androidx.ui.graphics)
    implementation(libs.androidx.ui.tooling.preview)
    implementation(libs.androidx.material3)
    implementation(libs.androidx.material.icons.extended)
    implementation("${libs.net.jna.get()}@aar")
    implementation(libs.kotlinx.coroutines.android)

    testImplementation(libs.junit)
    testImplementation(libs.kotlinx.coroutines.test)
    androidTestImplementation(libs.androidx.junit)
    debugImplementation(libs.androidx.ui.tooling)
}
