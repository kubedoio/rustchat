plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

val keystorePath = System.getenv("ANDROID_KEYSTORE_FILE")
val releaseKeystorePassword = System.getenv("ANDROID_KEYSTORE_PASSWORD")
val releaseKeyAlias = System.getenv("ANDROID_KEY_ALIAS")
val releaseKeyPassword = System.getenv("ANDROID_KEY_PASSWORD")
val signingValues = listOf(keystorePath, releaseKeystorePassword, releaseKeyAlias, releaseKeyPassword)
val presentSigningCount = signingValues.count { !it.isNullOrBlank() }
val releaseKeystoreReady = presentSigningCount == 4 && file(keystorePath!!).exists()
val hasReleaseSigning = releaseKeystoreReady

gradle.taskGraph.whenReady {
    val packagingRelease = allTasks.any { it.name == "assembleRelease" || it.name == "bundleRelease" }
    if (packagingRelease && presentSigningCount in 1..3) {
        throw GradleException("Incomplete release signing env: set all four ANDROID_KEYSTORE_* variables or none")
    }
    if (packagingRelease && presentSigningCount == 4 && !releaseKeystoreReady) {
        throw GradleException("ANDROID_KEYSTORE_FILE does not exist")
    }
}

fun buildStringProp(name: String, defaultValue: String): String =
    (project.findProperty(name) as? String) ?: System.getenv(name) ?: defaultValue

fun fcmBuildConfigField(name: String): String {
    val value = (project.findProperty(name) as? String) ?: System.getenv(name) ?: ""
    val escaped = value
        .replace("\\", "\\\\")
        .replace("\"", "\\\"")
        .replace("\n", "\\n")
        .replace("\r", "\\r")
    return "\"$escaped\""
}

android {
    namespace = "io.rustchat.lite.android"
    compileSdk = 36
    ndkVersion = "29.0.14206865"

    defaultConfig {
        applicationId = "io.rustchat.lite.android"
        minSdk = 29
        targetSdk = 36
        versionCode = buildStringProp("LITE_VERSION_CODE", "1").toInt()
        versionName = buildStringProp("LITE_VERSION_NAME", "0.1.0")
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        buildConfigField("String", "LITE_FCM_APP_ID", fcmBuildConfigField("LITE_FCM_APP_ID"))
        buildConfigField("String", "LITE_FCM_PROJECT_ID", fcmBuildConfigField("LITE_FCM_PROJECT_ID"))
        buildConfigField("String", "LITE_FCM_SENDER_ID", fcmBuildConfigField("LITE_FCM_SENDER_ID"))
        ndk {
            abiFilters += setOf("arm64-v8a", "x86_64")
        }
    }

    signingConfigs {
        if (hasReleaseSigning) {
            create("release") {
                storeFile = file(keystorePath!!)
                storePassword = releaseKeystorePassword
                keyAlias = releaseKeyAlias
                keyPassword = releaseKeyPassword
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            if (hasReleaseSigning) {
                signingConfig = signingConfigs.getByName("release")
            }
        }
    }

    buildFeatures {
        compose = true
        buildConfig = true
    }

    sourceSets.getByName("main").kotlin.directories += "build/generated/uniffi"

    testOptions {
        animationsDisabled = true
    }
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2026.04.01"))
    implementation("androidx.activity:activity-compose:1.13.1")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui")
    implementation("com.google.firebase:firebase-messaging:26.0.3")
    implementation("net.java.dev.jna:jna:5.19.1@aar")

    androidTestImplementation(platform("androidx.compose:compose-bom:2026.04.01"))
    androidTestImplementation("androidx.compose.ui:ui-test-junit4")
    androidTestImplementation("androidx.test.ext:junit:1.3.0")
    androidTestImplementation("androidx.test:runner:1.7.0")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.7.0")
    implementation("com.squareup.okhttp3:okhttp:5.4.0")
    androidTestImplementation("com.squareup.okhttp3:mockwebserver3:5.4.0")
    androidTestImplementation("com.squareup.okhttp3:okhttp-tls:5.4.0")
    debugImplementation("androidx.compose.ui:ui-test-manifest")
}
