// SPDX-License-Identifier: GPL-3.0-or-later
plugins {
    kotlin("jvm")
    id("org.jetbrains.compose")
    id("org.jetbrains.kotlin.plugin.compose")
    application
}

dependencies {
    implementation(project(":core"))
    implementation(compose.desktop.currentOs)
    implementation(compose.material3)
    implementation("org.json:json:20240303")
    testImplementation(kotlin("test"))
    testImplementation("org.junit.platform:junit-platform-launcher")
    @OptIn(org.jetbrains.compose.ExperimentalComposeLibrary::class)
    testImplementation(compose.uiTest)
}

// The graph's motion is one copy, compiled here and in the Android app.
kotlin {
    sourceSets["main"].kotlin.srcDir("../core/src/ui/kotlin")
}

// The mascot art is one copy, in the SwiftPM target; Compose reads the same directory as
// resources (icons/, banners/, illustrations/, brand/ at the classpath root).
sourceSets {
    main {
        resources.srcDir("../../swift/Sources/MasonMascot/Art")
    }
}

// `installDist` makes build/install/app/bin/app: the conformance and screenshot tool.
// The window itself runs with `./gradlew :app:run` (or `desktopRun`).
application {
    mainClass.set("mason.monitor.ToolKt")
}

tasks.register<JavaExec>("monitor") {
    group = "application"
    description = "Run the monitor window."
    classpath = sourceSets["main"].runtimeClasspath
    mainClass.set("mason.monitor.MainKt")
    jvmArgs("-Dapple.awt.application.name=MASON")
}

// `bin/mason-monitor` in the installed tree: the window, stamped with the commit it was built
// from (`-Pmason.build=<sha>`) so that it can tell when it is out of date.
val monitorScripts by tasks.registering(CreateStartScripts::class) {
    applicationName = "mason-monitor"
    mainClass.set("mason.monitor.MainKt")
    outputDir = layout.buildDirectory.dir("monitor-scripts").get().asFile
    classpath = tasks.named<CreateStartScripts>("startScripts").get().classpath
    defaultJvmOpts = listOf("-Dapple.awt.application.name=MASON") +
        (findProperty("mason.build")?.let { listOf("-Dmason.monitor.version=$it") } ?: emptyList())
}

distributions {
    main {
        contents {
            from(monitorScripts) { into("bin") }
        }
    }
}

tasks.test {
    useJUnitPlatform()
    // Skiko unpacks its native library under ~/.skiko by default. Where that is not writable or
    // not loadable (a sandboxed or shared home) every Skia-backed test dies with
    // UnsatisfiedLinkError, so give the tests a fresh directory inside the build tree.
    val skikoDir = layout.buildDirectory.dir("skiko").get().asFile
    systemProperty("skiko.data.path", skikoDir.absolutePath)
    doFirst { skikoDir.mkdirs() }

    // Skiko extracts and loads its native library in the test JVM, as the desktop run does.
    jvmArgs("--enable-native-access=ALL-UNNAMED")
    // Extract it somewhere this build owns, so a shared or read-only /tmp cannot break the load.
    val skikoTmp = layout.buildDirectory.dir("skiko-tmp").get().asFile
    doFirst { skikoTmp.mkdirs() }
    systemProperty("java.io.tmpdir", skikoTmp.absolutePath)
    systemProperty("skiko.data.path", skikoTmp.absolutePath)
    testLogging {
        exceptionFormat = org.gradle.api.tasks.testing.logging.TestExceptionFormat.FULL
    }
}

// Pin Java and Kotlin to one target so a newer runner JDK than Kotlin knows still builds.
java {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
}
tasks.withType<org.jetbrains.kotlin.gradle.tasks.KotlinCompile>().configureEach {
    compilerOptions.jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17)
}
