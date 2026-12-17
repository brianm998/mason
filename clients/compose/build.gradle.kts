// SPDX-License-Identifier: GPL-3.0-or-later
//
// The Compose monitor (Part 17): the same layout, behaviour and design tokens as the
// SwiftUI client, for macOS, Windows and Linux. `core` is everything that is not drawing
// (the connection, state, navigation, search, the conformance items); `app` is the
// Compose views, the window, and `monitor-tool`.
// The Android Gradle plugin is put on the build's classpath, and only when `:android` is in the
// build (settings.gradle.kts includes it with -Pmason.android=true), so the desktop build never
// resolves it. It has to be here, beside the Kotlin plugin, to share a class loader with it.
buildscript {
    repositories {
        google()
        mavenCentral()
    }
    if (gradle.rootProject.findProject(":android") != null || findProject(":android") != null) {
        dependencies { classpath("com.android.tools.build:gradle:8.5.2") }
    }
}

plugins {
    kotlin("jvm") version "2.1.0" apply false
    id("org.jetbrains.compose") version "1.7.3" apply false
    id("org.jetbrains.kotlin.plugin.compose") version "2.1.0" apply false
    id("com.squareup.wire") version "5.2.1" apply false
}

// Gradle prints a line per test only when a test task actually runs. A task it skips as
// up to date prints none, and the pipeline's gate then counts zero tests and fails. So the
// test tasks always run.
subprojects {
    tasks.withType<Test>().configureEach {
        outputs.upToDateWhen { false }
    }
    // Kotlin 2.1 compiles for JVM targets up to 23 and cannot run on a newer JDK. Where Gradle
    // itself runs on one (GitHub's ubuntu image defaults to JDK 25), compile with an installed
    // JDK 21 instead, as the Android CI job does; on JDK 23 or older nothing changes.
    if (JavaVersion.current() > JavaVersion.VERSION_23) {
        listOf("org.jetbrains.kotlin.jvm", "org.jetbrains.kotlin.android").forEach { id ->
            pluginManager.withPlugin(id) {
                extensions.configure<org.jetbrains.kotlin.gradle.dsl.KotlinProjectExtension>("kotlin") {
                    jvmToolchain(21)
                }
            }
        }
    }
}
