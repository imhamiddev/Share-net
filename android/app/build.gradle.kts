plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "dev.imhamiddev.sharenet"
    compileSdk = 34

    defaultConfig {
        applicationId = "dev.imhamiddev.sharenet"
        minSdk = 24
        targetSdk = 34
        // Keep local and untagged builds compatible with the bundled desktop app.
        val version = System.getenv("APP_VERSION") ?: rootProject.file("../desktop/Cargo.toml")
            .readLines().first { it.startsWith("version =") }.substringAfter('=').trim().trim('"')
        val (major, minor, patch) = version.substringBefore('-').split('.').map { it.toInt() }
        versionCode = System.getenv("APP_VERSION_CODE")?.toInt() ?: (major * 10000 + minor * 100 + patch)
        versionName = version
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }

    // Signing secrets come from environment variables (GitHub Actions secrets), never from the repo.
    val ksPath = System.getenv("KEYSTORE_PATH")
    signingConfigs {
        if (ksPath != null) {
            create("release") {
                storeFile = file(ksPath)
                storePassword = System.getenv("KEYSTORE_PASSWORD")
                keyAlias = System.getenv("KEY_ALIAS")
                keyPassword = System.getenv("KEY_PASSWORD")
            }
        }
    }
    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.findByName("release")
        }
    }
}

dependencies {
    testImplementation("junit:junit:4.13.2")
}
