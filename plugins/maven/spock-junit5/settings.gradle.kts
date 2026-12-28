rootProject.name = "spock-junit5"

if (file("../spock-trace").exists()) {
    includeBuild("../spock-trace")
}
