plugins {
    kotlin("jvm")
}

java {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
}

tasks.withType<org.jetbrains.kotlin.gradle.tasks.KotlinCompile>().configureEach {
    kotlinOptions.jvmTarget = "17"
}

dependencies {
    // Android only has X25519 of its own from 13 on; most TVs are older.
    implementation("com.google.crypto.tink:tink-android:1.24.0")
    testImplementation(kotlin("test"))
}

tasks.test {
    useJUnitPlatform()
}
