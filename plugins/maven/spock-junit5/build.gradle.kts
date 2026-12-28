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
    api("dev.leostera.spock:spock-trace:0.15.0")
    api("org.junit.jupiter:junit-jupiter-api:5.12.2")

    testImplementation(kotlin("test"))
    testImplementation("org.junit.jupiter:junit-jupiter:5.12.2")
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
                name.set("spock-junit5")
                description.set("Thin JUnit 5 Extension and @SpockSpec annotation adapter for spock-trace conformance.")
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
                    url.set("https://github.com/leostera/spock/tree/main/plugins/maven/spock-junit5")
                }
            }
        }
    }
}
