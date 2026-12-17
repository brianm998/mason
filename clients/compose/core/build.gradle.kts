// SPDX-License-Identifier: GPL-3.0-or-later
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    kotlin("jvm")
    id("org.jetbrains.compose")
    id("org.jetbrains.kotlin.plugin.compose")
    id("com.squareup.wire")
}

// One bytecode target for Java and Kotlin, whatever JDK runs Gradle. Left to the JDK, a runner whose
// default is newer than Kotlin can target (JDK 25 against Kotlin 2.1's 23) fails the build with
// "Inconsistent JVM-target compatibility". 17 is what the Android module compiles to.
java {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
}
kotlin {
    compilerOptions { jvmTarget.set(JvmTarget.JVM_17) }
}

dependencies {
    api(compose.runtime)
    api("com.squareup.wire:wire-runtime:5.2.1")
    implementation("com.squareup.wire:wire-moshi-adapter:5.2.1")
    implementation("com.squareup.moshi:moshi:1.15.1")
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    implementation("org.json:json:20240303")
    testImplementation(kotlin("test"))
}

// The messages come straight from the one schema, so Kotlin cannot drift from it.
wire {
    sourcePath {
        srcDir("../../../schemas")
    }
    kotlin { }
}

tasks.test {
    useJUnitPlatform()
    // Never skip as up-to-date: the test step counts the per-test lines `--info` prints, and a
    // skipped task prints none, which reads as "0 tests ran".
    outputs.upToDateWhen { false }
}
