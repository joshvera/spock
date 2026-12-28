// spock_trace.hpp — Zero-dependency single-header C++20 SDK for Spock:
//   - NDJSON trace recording (`spock trace`)
//   - Universal WASI & native deterministic simulation (`spock test`, `mode = dst`)
//   - `/dev/spock_ctl` fault-injection control plane client
//   - Closed-loop model-driven stdio loop (`spock test`, `mode = drive`)
//
// Compiles cleanly with `clang++ -std=c++20`, `g++ -std=c++20`, and `zig c++ -target wasm32-wasi`.
//
// MIT License — Copyright (c) Spock contributors

#pragma once

#include <cctype>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <functional>
#include <iostream>
#include <optional>
#include <span>
#include <sstream>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

namespace spock {

// ---------------------------------------------------------------------------
// JSON helpers
// ---------------------------------------------------------------------------

inline std::string json_escape(std::string_view src) {
    std::string out;
    out.reserve(src.size() + 8);
    for (unsigned char c : src) {
        switch (c) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default:
                if (c < 0x20) {
                    char buf[8];
                    std::snprintf(buf, sizeof(buf), "\\u%04x", static_cast<unsigned>(c));
                    out += buf;
                } else {
                    out.push_back(static_cast<char>(c));
                }
        }
    }
    return out;
}

inline std::string_view action_short_name(std::string_view action) {
    auto pos = action.rfind("::");
    return pos == std::string_view::npos ? action : action.substr(pos + 2);
}

namespace detail {

inline uint64_t parse_u64(std::string_view s, uint64_t fallback) {
    if (s.empty()) return fallback;
    uint64_t acc = 0;
    size_t i = 0;
    while (i < s.size() && std::isspace(static_cast<unsigned char>(s[i]))) i++;
    size_t start = i;
    while (i < s.size() && std::isdigit(static_cast<unsigned char>(s[i]))) {
        acc = acc * 10 + static_cast<uint64_t>(s[i] - '0');
        i++;
    }
    return i == start ? fallback : acc;
}

inline std::unordered_map<std::string, int> parse_faults_json(std::string_view json) {
    std::unordered_map<std::string, int> out;
    size_t i = 0;
    while (i < json.size()) {
        auto q1 = json.find('"', i);
        if (q1 == std::string_view::npos) break;
        std::string key;
        size_t j = q1 + 1;
        while (j < json.size() && json[j] != '"') {
            if (json[j] == '\\' && j + 1 < json.size()) j++;
            key.push_back(json[j++]);
        }
        auto colon = json.find(':', j);
        if (colon == std::string_view::npos) break;
        size_t k = colon + 1;
        while (k < json.size() && std::isspace(static_cast<unsigned char>(json[k]))) k++;
        size_t start = k;
        int val = 0;
        while (k < json.size() && std::isdigit(static_cast<unsigned char>(json[k]))) {
            val = val * 10 + (json[k] - '0');
            k++;
        }
        if (k > start) {
            if (val < 0) val = 0;
            if (val > 100) val = 100;
            out[std::move(key)] = val;
        }
        i = k;
    }
    return out;
}

inline std::optional<std::string> extract_json_string(std::string_view line, std::string_view field) {
    std::string needle = "\"" + std::string(field) + "\"";
    auto pos = line.find(needle);
    if (pos == std::string_view::npos) return std::nullopt;
    pos += needle.size();
    while (pos < line.size() && std::isspace(static_cast<unsigned char>(line[pos]))) pos++;
    if (pos >= line.size() || line[pos] != ':') return std::nullopt;
    pos++;
    while (pos < line.size() && std::isspace(static_cast<unsigned char>(line[pos]))) pos++;
    if (pos >= line.size() || line[pos] != '"') return std::nullopt;
    pos++;
    std::string out;
    while (pos < line.size() && line[pos] != '"') {
        if (line[pos] == '\\' && pos + 1 < line.size()) pos++;
        out.push_back(line[pos++]);
    }
    return out;
}

inline uint64_t extract_json_u64(std::string_view line, std::string_view field, uint64_t fallback) {
    std::string needle = "\"" + std::string(field) + "\"";
    auto pos = line.find(needle);
    if (pos == std::string_view::npos) return fallback;
    pos += needle.size();
    while (pos < line.size() && std::isspace(static_cast<unsigned char>(line[pos]))) pos++;
    if (pos >= line.size() || line[pos] != ':') return fallback;
    return parse_u64(line.substr(pos + 1), fallback);
}

inline std::optional<std::string> extract_json_compound(
    std::string_view line,
    std::string_view field,
    char open_ch,
    char close_ch) {
    std::string needle = "\"" + std::string(field) + "\"";
    auto pos = line.find(needle);
    if (pos == std::string_view::npos) return std::nullopt;
    pos += needle.size();
    while (pos < line.size() && std::isspace(static_cast<unsigned char>(line[pos]))) pos++;
    if (pos >= line.size() || line[pos] != ':') return std::nullopt;
    pos++;
    while (pos < line.size() && std::isspace(static_cast<unsigned char>(line[pos]))) pos++;
    if (pos >= line.size() || line[pos] != open_ch) return std::nullopt;
    size_t start = pos;
    int depth = 0;
    bool in_str = false;
    while (pos < line.size()) {
        char c = line[pos++];
        if (in_str) {
            if (c == '\\' && pos < line.size()) pos++;
            else if (c == '"') in_str = false;
        } else {
            if (c == '"') in_str = true;
            else if (c == open_ch) depth++;
            else if (c == close_ch && --depth == 0) {
                return std::string(line.substr(start, pos - start));
            }
        }
    }
    return std::nullopt;
}

} // namespace detail

// ---------------------------------------------------------------------------
// 1. In-memory Trace recorder (`spock trace`)
// ---------------------------------------------------------------------------

class Trace {
public:
    void init(std::string_view state_json) { observe(state_json); }

    void observe(std::string_view state_json) {
        lines_.push_back(std::string("{\"state\":") + std::string(state_json) + "}");
    }

    void end() { lines_.emplace_back(R"({"end":true})"); }

    void step(std::string_view action, std::string_view args_json, std::string_view state_json) {
        std::string line = "{\"action\":\"" + json_escape(action) + "\",\"args\":";
        line += args_json.empty() ? "[]" : std::string(args_json);
        line += ",\"state\":";
        line += state_json;
        line += "}";
        lines_.push_back(std::move(line));
    }

    void step(std::string_view action, std::string_view state_json) {
        step(action, "[]", state_json);
    }

    std::string to_ndjson() const {
        std::string out;
        for (const auto &line : lines_) {
            out += line;
            out.push_back('\n');
        }
        return out;
    }

    bool write_file(const std::string &path) const {
        std::FILE *f = std::fopen(path.c_str(), "wb");
        if (!f) return false;
        std::string data = to_ndjson();
        bool ok = std::fwrite(data.data(), 1, data.size(), f) == data.size();
        std::fclose(f);
        return ok;
    }

    size_t size() const noexcept { return lines_.size(); }

private:
    std::vector<std::string> lines_;
};

// ---------------------------------------------------------------------------
// 2. DstEnv (`SPOCK_SEED`, `SPOCK_STEPS`, `SPOCK_FAULTS`)
// ---------------------------------------------------------------------------

struct DstEnv {
    uint64_t seed = 0;
    size_t steps = 20;
    std::unordered_map<std::string, int> faults;

    static DstEnv from_strings(
        std::optional<std::string_view> seed_str,
        std::optional<std::string_view> steps_str,
        std::optional<std::string_view> faults_json,
        uint64_t default_seed = 0,
        size_t default_steps = 20) {
        DstEnv env;
        env.seed = seed_str ? detail::parse_u64(*seed_str, default_seed) : default_seed;
        env.steps = steps_str
            ? static_cast<size_t>(detail::parse_u64(*steps_str, default_steps))
            : default_steps;
        if (faults_json) env.faults = detail::parse_faults_json(*faults_json);
        return env;
    }

    static DstEnv read(uint64_t default_seed = 0, size_t default_steps = 20) {
        auto opt = [](const char *k) -> std::optional<std::string_view> {
            const char *v = std::getenv(k);
            return (v && *v) ? std::optional<std::string_view>(v) : std::nullopt;
        };
        return from_strings(
            opt("SPOCK_SEED"),
            opt("SPOCK_STEPS"),
            opt("SPOCK_FAULTS"),
            default_seed,
            default_steps);
    }

    int fault_pct(const std::string &name) const {
        auto it = faults.find(name);
        return it == faults.end() ? 0 : it->second;
    }

    bool has_fault(const std::string &name) const { return fault_pct(name) > 0; }
};

// ---------------------------------------------------------------------------
// 3. Deterministic SplitMix64 PRNG
// ---------------------------------------------------------------------------

class DstRng {
public:
    explicit DstRng(uint64_t seed) noexcept : state_(seed) {}

    uint64_t next_u64() noexcept {
        state_ += 0x9E3779B97F4A7C15ULL;
        uint64_t z = state_;
        z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ULL;
        z = (z ^ (z >> 27)) * 0x94D049BB133111EBULL;
        return z ^ (z >> 31);
    }

    uint64_t bound(uint64_t n) noexcept { return n <= 1 ? 0 : next_u64() % n; }

    int64_t range(int64_t lo, int64_t hi_inclusive) noexcept {
        if (hi_inclusive <= lo) return lo;
        uint64_t span = static_cast<uint64_t>(hi_inclusive - lo) + 1ULL;
        return lo + static_cast<int64_t>(next_u64() % span);
    }

    bool boolean() noexcept { return (next_u64() & 1ULL) != 0; }

    bool chance(int pct) noexcept {
        if (pct <= 0) return false;
        if (pct >= 100) return true;
        return static_cast<int>(next_u64() % 100ULL) < pct;
    }

    template <typename T>
    const T &pick(std::span<const T> items) {
        return items[static_cast<size_t>(bound(items.size()))];
    }

    template <typename T>
    const T &pick(const std::vector<T> &items) {
        return items[static_cast<size_t>(bound(items.size()))];
    }

private:
    uint64_t state_;
};

// ---------------------------------------------------------------------------
// 4. NDJSON Streaming Emitter (`mode = dst`)
// ---------------------------------------------------------------------------

class DstEmitter {
public:
    explicit DstEmitter(std::ostream &out = std::cout, bool flush_each = true) noexcept
        : out_(out), flush_each_(flush_each) {}

    void init(std::string_view state_json) { observe(state_json); }

    void observe(std::string_view state_json) {
        out_ << "{\"state\":" << state_json << "}\n";
        if (flush_each_) out_.flush();
    }

    void end() {
        out_ << "{\"end\":true}\n";
        if (flush_each_) out_.flush();
    }

    void step(std::string_view action, std::string_view args_json, std::string_view state_json) {
        out_ << "{\"action\":\"" << json_escape(action) << "\",\"args\":"
             << (args_json.empty() ? "[]" : args_json)
             << ",\"state\":" << state_json << "}\n";
        if (flush_each_) out_.flush();
    }

    void step(std::string_view action, std::string_view state_json) {
        step(action, "[]", state_json);
    }

private:
    std::ostream &out_;
    bool flush_each_;
};

// ---------------------------------------------------------------------------
// 5. `/dev/spock_ctl` Control Plane Client
// ---------------------------------------------------------------------------

class DstCtl {
public:
    explicit DstCtl(std::string path_override = {}) {
        if (!path_override.empty()) {
            path_ = std::move(path_override);
        } else if (const char *env = std::getenv("SPOCK_CTL_PATH"); env && *env) {
            path_ = env;
        } else {
            path_ = "/dev/spock_ctl";
        }
        std::FILE *probe = std::fopen(path_.c_str(), "r+");
        if (probe) {
            available_ = true;
            std::fclose(probe);
        } else {
            available_ = false;
        }
    }

    bool available() const noexcept { return available_; }
    const std::string &path() const noexcept { return path_; }

    std::optional<std::string> call(std::string_view req_json) {
        if (!available_) return std::nullopt;
        std::FILE *f = std::fopen(path_.c_str(), "r+");
        if (!f) {
            available_ = false;
            return std::nullopt;
        }
        if (std::fwrite(req_json.data(), 1, req_json.size(), f) != req_json.size()) {
            std::fclose(f);
            return std::nullopt;
        }
        if (req_json.empty() || req_json.back() != '\n') std::fputc('\n', f);
        std::fflush(f);
        std::rewind(f);
        std::string resp;
        char chunk[512];
        while (std::fgets(chunk, sizeof(chunk), f) != nullptr) {
            resp += chunk;
            if (!resp.empty() && resp.back() == '\n') break;
        }
        std::fclose(f);
        while (!resp.empty() && (resp.back() == '\n' || resp.back() == '\r')) resp.pop_back();
        return resp;
    }

    std::optional<std::string> ping() { return call("{\"op\":\"ping\"}"); }

    bool time_advance(uint64_t ms) {
        return call("{\"op\":\"time.advance\",\"ms\":" + std::to_string(ms) + "}").has_value();
    }

    bool time_jump(int64_t delta_ms) {
        return call("{\"op\":\"time.jump\",\"delta_ms\":" + std::to_string(delta_ms) + "}").has_value();
    }

    bool vfs_power_loss() { return call("{\"op\":\"vfs.power_loss\"}").has_value(); }

    bool vfs_corrupt(std::string_view file_path, uint64_t offset, uint64_t len) {
        return call(
            "{\"op\":\"vfs.corrupt\",\"path\":\"" + json_escape(file_path) +
            "\",\"offset\":" + std::to_string(offset) +
            ",\"len\":" + std::to_string(len) + "}").has_value();
    }

    bool net_partition(std::string_view a, std::string_view b) {
        return call(
            "{\"op\":\"net.partition\",\"a\":\"" + json_escape(a) +
            "\",\"b\":\"" + json_escape(b) + "\"}").has_value();
    }

    bool net_heal() { return call("{\"op\":\"net.heal\"}").has_value(); }

    bool faults_chaos(std::string_view intensity = "medium") {
        return call(
            "{\"op\":\"faults.chaos\",\"intensity\":\"" + json_escape(intensity) + "\"}").has_value();
    }

    bool faults_clear() { return call("{\"op\":\"faults.clear\"}").has_value(); }

    bool trace_note(std::string_view note) {
        return call("{\"op\":\"trace.note\",\"note\":\"" + json_escape(note) + "\"}").has_value();
    }

private:
    std::string path_;
    bool available_ = false;
};

// ---------------------------------------------------------------------------
// 6. `mode = drive` Closed-Loop Stdio Protocol
// ---------------------------------------------------------------------------

enum class DriveOutcome { Took, Refused, Unsupported, Error };

struct DriveStepResult {
    DriveOutcome outcome = DriveOutcome::Took;
    std::string state_json = "{}";
    std::vector<std::string> saw_json;
    std::string error;

    static DriveStepResult took(std::string state, std::vector<std::string> saw = {}) {
        return {DriveOutcome::Took, std::move(state), std::move(saw), {}};
    }
    static DriveStepResult refused(std::string state) {
        return {DriveOutcome::Refused, std::move(state), {}, {}};
    }
    static DriveStepResult unsupported(std::string state = "{}") {
        return {DriveOutcome::Unsupported, std::move(state), {}, {}};
    }
    static DriveStepResult err(std::string msg) {
        return {DriveOutcome::Error, "{}", {}, std::move(msg)};
    }
};

struct DriveResetInfo {
    uint64_t run = 0;
    uint64_t seed = 0;
    std::unordered_map<std::string, int> faults;
};

template <typename ResetFn, typename StepFn>
inline void run_drive(
    ResetFn &&on_reset,
    StepFn &&on_step,
    std::istream &in = std::cin,
    std::ostream &out = std::cout) {
    std::string line;
    while (std::getline(in, line)) {
        auto op = detail::extract_json_string(line, "op");
        if (!op) continue;
        if (*op == "quit") break;
        if (*op == "reset") {
            DriveResetInfo info;
            info.run = detail::extract_json_u64(line, "run", 0);
            info.seed = detail::extract_json_u64(line, "seed", 0);
            if (auto f = detail::extract_json_compound(line, "faults", '{', '}')) {
                info.faults = detail::parse_faults_json(*f);
            }
            std::string state = on_reset(info);
            out << "{\"state\":" << state << "}\n";
            out.flush();
        } else if (*op == "step") {
            std::string action = detail::extract_json_string(line, "action").value_or("");
            std::string args = detail::extract_json_compound(line, "args", '[', ']').value_or("[]");
            DriveStepResult res = on_step(action, args);
            if (res.outcome == DriveOutcome::Error) {
                out << "{\"error\":\"" << json_escape(res.error.empty() ? "step error" : res.error) << "\"}\n";
            } else {
                const char *tag = res.outcome == DriveOutcome::Took ? "took"
                    : res.outcome == DriveOutcome::Refused ? "refused"
                    : "unsupported";
                out << "{\"outcome\":\"" << tag << "\",\"state\":" << res.state_json;
                if (!res.saw_json.empty()) {
                    out << ",\"saw\":[";
                    for (size_t i = 0; i < res.saw_json.size(); i++) {
                        if (i > 0) out << ',';
                        out << res.saw_json[i];
                    }
                    out << ']';
                }
                out << "}\n";
            }
            out.flush();
        }
    }
}

} // namespace spock
