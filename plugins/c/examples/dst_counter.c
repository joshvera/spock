#define SPOCK_TRACE_IMPLEMENTATION
#include "../spock_trace.h"

int main(int argc, char **argv) {
    bool buggy = false;
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--buggy") == 0) buggy = true;
    }

    spock_dst_env_t env = spock_dst_env_read(0, 20);
    spock_dst_rng_t rng;
    spock_dst_rng_init(&rng, env.seed);

    spock_dst_emitter_t em;
    spock_dst_emitter_init(&em, stdout);

    spock_dst_ctl_t ctl;
    spock_dst_ctl_open(&ctl, NULL);

    int count = 0;
    const int cap = 4;
    spock_dst_emit_init(&em, "{\"count\":0}");

    for (size_t i = 0; i < env.steps; i++) {
        char state[64];
        bool do_inc = spock_dst_rng_bool(&rng);
        if (do_inc && (buggy || count < cap)) {
            count += 1;
            snprintf(state, sizeof(state), "{\"count\":%d}", count);
            spock_dst_emit_step_noargs(&em, "State::inc", state);
        } else if (count > 0) {
            count -= 1;
            snprintf(state, sizeof(state), "{\"count\":%d}", count);
            spock_dst_emit_step_noargs(&em, "State::dec", state);
        } else {
            count += 1;
            snprintf(state, sizeof(state), "{\"count\":%d}", count);
            spock_dst_emit_step_noargs(&em, "State::inc", state);
        }
        if (spock_dst_ctl_is_available(&ctl) && (i % 5 == 0)) {
            spock_dst_ctl_time_advance(&ctl, 10);
        }
    }
    return 0;
}
