plugins {
    kotlin("jvm") version "2.1.20"
    `maven-publish`
}

group = "dev.leostera.spock"
version = "0.15.0"

repositories {
    mavenCentral()
}

dependencies {
    api("org.slf4j:slf4j-api:2.0.17")
    implementation("com.google.code.gson:gson:2.13.1")

    // Optional integrations: compiled against, not forced onto downstream runtime classpaths.
    compileOnly("io.opentelemetry:opentelemetry-sdk-trace:1.49.0")
    compileOnly("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.10.2")

    testImplementation(kotlin("test"))
    testImplementation("org.junit.jupiter:junit-jupiter:5.12.2")
    testImplementation("io.opentelemetry:opentelemetry-sdk-trace:1.49.0")
    testImplementation("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.10.2")
}

kotlin {
    jvmToolchain(21)
}

java {
    withSourcesJar()
    withJavadocJar()
}

tasks.test {
    useJUnitPlatform()
    testLogging {
        events("passed", "skipped", "failed")
        exceptionFormat = org.gradle.api.tasks.testing.logging.TestExceptionFormat.FULL
    }
}

publishing {
    publications {
        create<MavenPublication>("mavenJava") {
            from(components["java"])
            pom {
                name.set("spock-trace")
                description.set("Kotlin/JVM core trace recorder, coverage tracker, and SLF4J/OpenTelemetry/Coroutines hooks for spock trace conformance.")
                url.set("https://github.com/leostera/spock")
                licenses {
                    license {
                        name.set("MIT License")
                        url.set("https://opensource.org/licenses/MIT")
                    }
                }
                scm {
                    connection.set("scm:git:git://github.com/leostera/spock.git")
                    developerConnection.set("scm:git:ssh://github.com/leostera/spock.git")
                    url.set("https://github.com/leostera/spock/tree/main/plugins/maven/spock-trace")
                }
            }
        }
    }
}
