#include "../spock_trace.hpp"

#include <string>

int main(int argc, char **argv) {
    bool buggy = false;
    for (int i = 1; i < argc; i++) {
        if (std::string_view(argv[i]) == "--buggy") buggy = true;
    }

    auto env = spock::DstEnv::read(0, 20);
    spock::DstRng rng(env.seed);
    spock::DstEmitter em(std::cout);
    spock::DstCtl ctl;

    int count = 0;
    constexpr int cap = 4;
    em.init(R"({"count":0})");

    for (size_t i = 0; i < env.steps; i++) {
        if (rng.boolean() && (buggy || count < cap)) {
            count += 1;
            em.step("State::inc", "{\"count\":" + std::to_string(count) + "}");
        } else if (count > 0) {
            count -= 1;
            em.step("State::dec", "{\"count\":" + std::to_string(count) + "}");
        } else {
            count += 1;
            em.step("State::inc", "{\"count\":" + std::to_string(count) + "}");
        }
        if (ctl.available() && (i % 5 == 0)) {
            ctl.time_advance(10);
        }
    }
    return 0;
}
