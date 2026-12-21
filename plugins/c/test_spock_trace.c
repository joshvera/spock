#define SPOCK_TRACE_IMPLEMENTATION
#include "spock_trace.h"

#include <assert.h>

typedef struct {
    int count;
} counter_ctx_t;

static int test_reset(
    void *raw,
    uint64_t run_id,
    uint64_t seed,
    const char *faults_json,
    char *state_out,
    size_t state_cap) {
    (void)run_id;
    (void)seed;
    (void)faults_json;
    counter_ctx_t *c = (counter_ctx_t *)raw;
    c->count = 0;
    snprintf(state_out, state_cap, "{\"count\":%d}", c->count);
    return 0;
}

static spock_drive_outcome_t test_step(
    void *raw,
    const char *action,
    const char *args_json,
    char *state_out,
    size_t state_cap,
    char *err_out,
    size_t err_cap) {
    (void)args_json;
    (void)err_out;
    (void)err_cap;
    counter_ctx_t *c = (counter_ctx_t *)raw;
    const char *short_name = spock_action_short_name(action);
    if (strcmp(short_name, "inc") == 0) {
        if (c->count >= 2) {
            snprintf(state_out, state_cap, "{\"count\":%d}", c->count);
            return SPOCK_DRIVE_REFUSED;
        }
        c->count += 1;
        snprintf(state_out, state_cap, "{\"count\":%d}", c->count);
        return SPOCK_DRIVE_TOOK;
    }
    snprintf(state_out, state_cap, "{\"count\":%d}", c->count);
    return SPOCK_DRIVE_UNSUPPORTED;
}

int main(void) {
    /* 1. DstEnv parsing */
    spock_dst_env_t env = spock_dst_env_from_strings("42", "25", "{\"crash\":20,\"drop\":15}", 0, 10);
    assert(env.seed == 42);
    assert(env.steps == 25);
    assert(spock_dst_env_fault_pct(&env, "crash") == 20);
    assert(spock_dst_env_fault_pct(&env, "drop") == 15);
    assert(spock_dst_env_fault_pct(&env, "missing") == 0);
    assert(spock_dst_env_has_fault(&env, "crash"));
    assert(!spock_dst_env_has_fault(&env, "missing"));

    /* 2. SplitMix64 golden vector (matches Rust/Go/TS/Python/Ruby/Swift/Kotlin/C#/Gleam) */
    spock_dst_rng_t rng;
    spock_dst_rng_init(&rng, 0);
    assert(spock_dst_rng_u64(&rng) == 0xE220A8397B1DCDAFULL);
    assert(spock_dst_rng_u64(&rng) == 0x6E789E6AA1B965F4ULL);
    int64_t r = spock_dst_rng_range(&rng, 5, 10);
    assert(r >= 5 && r <= 10);
    assert(!spock_dst_rng_chance(&rng, 0));
    assert(spock_dst_rng_chance(&rng, 100));

    /* 3. NDJSON emitter */
    FILE *tmp = tmpfile();
    assert(tmp != NULL);
    spock_dst_emitter_t em;
    spock_dst_emitter_init(&em, tmp);
    assert(spock_dst_emit_init(&em, "{\"count\":0}") == 0);
    assert(spock_dst_emit_step(&em, "State::inc", "[1]", "{\"count\":1}") == 0);
    rewind(tmp);
    char buf[512];
    size_t n = fread(buf, 1, sizeof(buf) - 1, tmp);
    buf[n] = '\0';
    fclose(tmp);
    assert(strstr(buf, "{\"state\":{\"count\":0}}\n") != NULL);
    assert(strstr(buf, "{\"action\":\"State::inc\",\"args\":[1],\"state\":{\"count\":1}}\n") != NULL);

    /* 4. Control plane roundtrip against a temp file */
    const char *ctl_path = "/tmp/spock_c_ctl_test.jsonl";
    FILE *cf = fopen(ctl_path, "w");
    assert(cf != NULL);
    fclose(cf);
    spock_dst_ctl_t ctl;
    spock_dst_ctl_open(&ctl, ctl_path);
    assert(spock_dst_ctl_is_available(&ctl));
    char resp[256];
    assert(spock_dst_ctl_ping(&ctl, resp, sizeof(resp)) == 0);
    assert(strcmp(resp, "{\"op\":\"ping\"}") == 0);
    assert(spock_dst_ctl_time_advance(&ctl, 250) == 0);
    remove(ctl_path);

    /* 5. Action short name & drive stdio protocol */
    assert(strcmp(spock_action_short_name("State::inc"), "inc") == 0);
    assert(strcmp(spock_action_short_name("inc"), "inc") == 0);

    FILE *din = tmpfile();
    FILE *dout = tmpfile();
    assert(din && dout);
    fputs("{\"op\":\"reset\",\"run\":0,\"seed\":7,\"faults\":{}}\n", din);
    fputs("{\"op\":\"step\",\"action\":\"State::inc\",\"args\":[]}\n", din);
    fputs("{\"op\":\"step\",\"action\":\"State::inc\",\"args\":[]}\n", din);
    fputs("{\"op\":\"step\",\"action\":\"State::inc\",\"args\":[]}\n", din);
    fputs("{\"op\":\"quit\"}\n", din);
    rewind(din);
    counter_ctx_t ctx = {0};
    assert(spock_drive_run(din, dout, &ctx, test_reset, test_step) == 0);
    rewind(dout);
    n = fread(buf, 1, sizeof(buf) - 1, dout);
    buf[n] = '\0';
    fclose(din);
    fclose(dout);
    assert(strstr(buf, "{\"state\":{\"count\":0}}\n") != NULL);
    assert(strstr(buf, "{\"outcome\":\"took\",\"state\":{\"count\":1}}\n") != NULL);
    assert(strstr(buf, "{\"outcome\":\"took\",\"state\":{\"count\":2}}\n") != NULL);
    assert(strstr(buf, "{\"outcome\":\"refused\",\"state\":{\"count\":2}}\n") != NULL);

    printf("c spock_trace tests: all passed\n");
    return 0;
}
