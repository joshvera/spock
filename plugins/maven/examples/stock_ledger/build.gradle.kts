plugins {
    kotlin("jvm") version "2.1.20"
}

repositories {
    mavenCentral()
}

dependencies {
    implementation("org.slf4j:slf4j-api:2.0.17")

    testImplementation("dev.leostera.spock:spock-junit5:0.15.0")
    testImplementation(kotlin("test"))
    testImplementation("org.junit.jupiter:junit-jupiter:5.12.2")
}

kotlin {
    jvmToolchain(21)
}

tasks.test {
    val runFailing = !System.getenv("SPOCK_FAILING_EXAMPLES").isNullOrEmpty()
    inputs.property("spockFailingExamples", runFailing)

    useJUnitPlatform {
        if (runFailing) {
            includeTags("failing_example")
        } else {
            excludeTags("failing_example")
        }
    }
    testLogging {
        events("passed", "skipped", "failed")
        exceptionFormat = org.gradle.api.tasks.testing.logging.TestExceptionFormat.FULL
    }
}
