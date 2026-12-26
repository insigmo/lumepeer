// Google's copy of Maven Central stands before Central itself here and in
// buildSrc: Central turns away the shared addresses of GitHub's machines with
// "429 Too Many Requests" (ADR 0184).
buildscript {
    repositories {
        google()
        maven("https://maven-central.storage-download.googleapis.com/maven2/")
        mavenCentral()
    }
    dependencies {
        classpath("com.android.tools.build:gradle:9.5.2")
        classpath("org.jetbrains.kotlin:kotlin-gradle-plugin:2.2.10")
    }
}

allprojects {
    repositories {
        google()
        maven("https://maven-central.storage-download.googleapis.com/maven2/")
        mavenCentral()
    }
}

tasks.register("clean").configure {
    delete("build")
}

