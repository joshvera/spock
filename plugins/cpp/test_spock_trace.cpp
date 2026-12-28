#include "spock_trace.hpp"

#include <cassert>
#include <cstdio>
#include <fstream>
#include <sstream>

int main() {
    // 1. DstEnv
    auto env = spock::DstEnv::from_strings("42", "25", R"({"crash":20,"drop":15})");
    assert(env.seed == 42);
    assert(env.steps == 25);
    assert(env.fault_pct("crash") == 20);
    assert(env.fault_pct("drop") == 15);
    assert(env.has_fault("crash"));
    assert(!env.has_fault("missing"));

    // 2. SplitMix64 golden vector
    spock::DstRng rng(0);
    assert(rng.next_u64() == 0xE220A8397B1DCDAFULL);
    assert(rng.next_u64() == 0x6E789E6AA1B965F4ULL);
    int64_t r = rng.range(3, 9);
    assert(r >= 3 && r <= 9);
    assert(!rng.chance(0));
    assert(rng.chance(100));

    // 3. Trace & DstEmitter
    spock::Trace tr;
    tr.init(R"({"count":0})");
    tr.step("State::inc", "[1]", R"({"count":1})");
    assert(tr.size() == 2);
    assert(tr.to_ndjson().find(R"({"action":"State::inc","args":[1],"state":{"count":1}})") != std::string::npos);

    std::ostringstream oss;
    spock::DstEmitter em(oss);
    em.init(R"({"count":0})");
    em.step("State::inc", R"({"count":1})");
    assert(oss.str().find(R"({"state":{"count":0}})") != std::string::npos);

    tr.observe(R"({"count":2})");
    tr.end();
    assert(tr.size() == 4);
    assert(tr.to_ndjson() ==
           "{\"state\":{\"count\":0}}\n"
           "{\"action\":\"State::inc\",\"args\":[1],\"state\":{\"count\":1}}\n"
           "{\"state\":{\"count\":2}}\n"
           "{\"end\":true}\n");
    em.observe(R"({"count":2})");
    em.end();
    assert(oss.str() ==
           "{\"state\":{\"count\":0}}\n"
           "{\"action\":\"State::inc\",\"args\":[],\"state\":{\"count\":1}}\n"
           "{\"state\":{\"count\":2}}\n"
           "{\"end\":true}\n");

    struct SyncCounter : std::stringbuf {
        int count = 0;
        int sync() override { ++count; return 0; }
    } buffer;
    std::ostream counted(&buffer);
    for (bool flush : {false, true}) {
        spock::DstEmitter emitter(counted, flush);
        emitter.observe("{}");
        emitter.end();
        assert(buffer.count == (flush ? 2 : 0));
    }

    // 4. Control plane mock file roundtrip
    const std::string ctl_path = "/tmp/spock_cpp_ctl_test.jsonl";
    { std::ofstream create(ctl_path); }
    spock::DstCtl ctl(ctl_path);
    assert(ctl.available());
    auto resp = ctl.ping();
    assert(resp.has_value() && *resp == R"({"op":"ping"})");
    assert(ctl.time_advance(100));
    std::remove(ctl_path.c_str());

    // 5. mode = drive loop
    std::istringstream din(
        "{\"op\":\"reset\",\"run\":0,\"seed\":7,\"faults\":{}}\n"
        "{\"op\":\"step\",\"action\":\"State::inc\",\"args\":[]}\n"
        "{\"op\":\"step\",\"action\":\"State::inc\",\"args\":[]}\n"
        "{\"op\":\"quit\"}\n");
    std::ostringstream dout;
    int count = 0;
    spock::run_drive(
        [&](const spock::DriveResetInfo &) {
            count = 0;
            return std::string(R"({"count":0})");
        },
        [&](std::string_view action, std::string_view) {
            if (spock::action_short_name(action) == "inc") {
                if (count >= 1) return spock::DriveStepResult::refused(R"({"count":1})");
                count++;
                return spock::DriveStepResult::took(R"({"count":1})");
            }
            return spock::DriveStepResult::unsupported();
        },
        din,
        dout);
    auto out = dout.str();
    assert(out.find(R"({"state":{"count":0}})") != std::string::npos);
    assert(out.find(R"({"outcome":"took","state":{"count":1}})") != std::string::npos);
    assert(out.find(R"({"outcome":"refused","state":{"count":1}})") != std::string::npos);

    std::cout << "cpp spock_trace tests: all passed\n";
    return 0;
}
