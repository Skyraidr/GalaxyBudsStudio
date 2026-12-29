import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "dev.galaxybudsstudio.shizukuaudio.client"
    compileSdk = 36

    defaultConfig {
        minSdk = 24
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    testOptions {
        unitTests.isReturnDefaultValues = true
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_17)
    }
}

dependencies {
    api(project(":aidl"))
    implementation(project(":userservice"))
    implementation("dev.rikka.shizuku:api:13.1.5")
    implementation("dev.rikka.shizuku:provider:13.1.5")
    implementation("com.microsoft.onnxruntime:onnxruntime-android:1.22.0")
    testImplementation("junit:junit:4.13.2")
}

/**
 * Stages the compiled release AARs (:aidl, :userservice, :client) plus non-AndroidX runtime
 * dependencies (Shizuku AARs + kotlin-stdlib JARs) into gitignored `build/dotnet-staging/`
 * so `GalaxyBudsClient.Android.csproj` packages them cleanly with zero DEX collisions against
 * `Xamarin.AndroidX.*`.
 */
tasks.register("stageForDotNetAndroid") {
    dependsOn(":aidl:assembleRelease", ":userservice:assembleRelease", "assembleRelease")
    doLast {
        val outDir = rootProject.layout.buildDirectory.dir("dotnet-staging").get().asFile
        if (outDir.exists()) outDir.deleteRecursively()
        outDir.mkdirs()

        listOf(
            rootProject.file("aidl/build/outputs/aar/aidl-release.aar"),
            rootProject.file("userservice/build/outputs/aar/userservice-release.aar"),
            layout.buildDirectory.file("outputs/aar/client-release.aar").get().asFile
        ).forEach { aar ->
            if (aar.exists()) {
                aar.copyTo(outDir.resolve(aar.name), overwrite = true)
            }
        }

        val runtimeCfg = configurations.getByName("releaseRuntimeClasspath")
        val externalArtifacts = runtimeCfg.incoming.artifactView {
            componentFilter { it is org.gradle.api.artifacts.component.ModuleComponentIdentifier }
            lenient(true)
        }.artifacts

        externalArtifacts.forEach { artifact ->
            val id = artifact.id.componentIdentifier as? org.gradle.api.artifacts.component.ModuleComponentIdentifier ?: return@forEach
            val group = id.group
            val name = id.module
            val version = id.version
            val file = artifact.file
            val ext = file.extension.lowercase()
            // Exclude androidx.* and org.jetbrains.* (already supplied by Xamarin.AndroidX / Xamarin.Kotlin.StdLib)
            // to prevent D8/R8 duplicate class DEX collisions.
            val isExcluded = group.startsWith("androidx.") ||
                group.startsWith("org.jetbrains") ||
                group.startsWith("com.google.guava")
            if (!isExcluded && (ext == "aar" || ext == "jar") && file.exists()) {
                val targetName = "${group.replace('.', '_')}_${name}-${version}.${ext}"
                file.copyTo(outDir.resolve(targetName), overwrite = true)
            }
        }
        println("Staged ${outDir.listFiles()?.size ?: 0} artifacts into ${outDir.absolutePath}")
    }
}
