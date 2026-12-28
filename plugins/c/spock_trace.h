/*
 * spock_trace.h — Zero-dependency single-header C11 SDK for Spock:
 *   - NDJSON trace recording (`spock trace`)
 *   - Deterministic Simulation Testing (`spock test`, `mode = dst`, native & WASI)
 *   - `/dev/spock_ctl` fault-injection control plane client
 *   - Model-driven stdio loop (`spock test`, `mode = drive`)
 *
 * Usage:
 *   In ONE .c file:
 *     #define SPOCK_TRACE_IMPLEMENTATION
 *     #include "spock_trace.h"
 *   Or header-only in any file:
 *     #define SPOCK_TRACE_STATIC
 *     #include "spock_trace.h"
 *
 * Compiles cleanly with `cc -std=c11`, `clang`, `gcc`, and `zig cc -target wasm32-wasi`.
 *
 * MIT License — Copyright (c) Spock contributors
 */

#ifndef SPOCK_TRACE_H
#define SPOCK_TRACE_H

#include <ctype.h>
#include <errno.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef SPOCK_TRACE_STATIC
#define SPOCK_API static inline
#ifndef SPOCK_TRACE_IMPLEMENTATION
#define SPOCK_TRACE_IMPLEMENTATION
#endif
#else
#define SPOCK_API
#endif

#ifdef __cplusplus
extern "C" {
#endif

/* -------------------------------------------------------------------------- */
/* 1. Environment (`SPOCK_SEED`, `SPOCK_STEPS`, `SPOCK_FAULTS`)               */
/* -------------------------------------------------------------------------- */

#define SPOCK_MAX_FAULTS 32
#define SPOCK_FAULT_KEY_LEN 64

typedef struct {
    char key[SPOCK_FAULT_KEY_LEN];
    int pct;
} spock_fault_entry_t;

typedef struct {
    uint64_t seed;
    size_t steps;
    size_t fault_count;
    spock_fault_entry_t faults[SPOCK_MAX_FAULTS];
} spock_dst_env_t;

SPOCK_API spock_dst_env_t spock_dst_env_from_strings(
    const char *seed_str,
    const char *steps_str,
    const char *faults_json,
    uint64_t default_seed,
    size_t default_steps);

SPOCK_API spock_dst_env_t spock_dst_env_read(uint64_t default_seed, size_t default_steps);
SPOCK_API int spock_dst_env_fault_pct(const spock_dst_env_t *env, const char *name);
SPOCK_API bool spock_dst_env_has_fault(const spock_dst_env_t *env, const char *name);

/* -------------------------------------------------------------------------- */
/* 2. Deterministic SplitMix64 PRNG (bit-identical across all Spock SDKs)     */
/* -------------------------------------------------------------------------- */

typedef struct {
    uint64_t state;
} spock_dst_rng_t;

SPOCK_API void spock_dst_rng_init(spock_dst_rng_t *rng, uint64_t seed);
SPOCK_API uint64_t spock_dst_rng_u64(spock_dst_rng_t *rng);
SPOCK_API uint64_t spock_dst_rng_bound(spock_dst_rng_t *rng, uint64_t bound);
SPOCK_API int64_t spock_dst_rng_range(spock_dst_rng_t *rng, int64_t lo, int64_t hi_inclusive);
SPOCK_API bool spock_dst_rng_bool(spock_dst_rng_t *rng);
SPOCK_API bool spock_dst_rng_chance(spock_dst_rng_t *rng, int pct);

/* -------------------------------------------------------------------------- */
/* 3. NDJSON Trace Emitter (`spock trace` & `spock test` `mode = dst`)        */
/* -------------------------------------------------------------------------- */

typedef struct {
    FILE *out;
    bool flush_each;
} spock_dst_emitter_t;

SPOCK_API void spock_dst_emitter_init(spock_dst_emitter_t *em, FILE *out);
SPOCK_API int spock_dst_emit_init(spock_dst_emitter_t *em, const char *state_json);
SPOCK_API int spock_dst_emit_step(
    spock_dst_emitter_t *em,
    const char *action,
    const char *args_json,
    const char *state_json);
SPOCK_API int spock_dst_emit_step_noargs(
    spock_dst_emitter_t *em,
    const char *action,
    const char *state_json);
SPOCK_API size_t spock_json_escape(const char *src, char *dst, size_t dst_cap);

/* -------------------------------------------------------------------------- */
/* 4. `/dev/spock_ctl` Control Plane Client                                   */
/* -------------------------------------------------------------------------- */

typedef struct {
    char path[256];
    bool available;
} spock_dst_ctl_t;

SPOCK_API void spock_dst_ctl_open(spock_dst_ctl_t *ctl, const char *path_override);
SPOCK_API bool spock_dst_ctl_is_available(const spock_dst_ctl_t *ctl);
SPOCK_API int spock_dst_ctl_call(
    spock_dst_ctl_t *ctl,
    const char *req_json,
    char *resp_buf,
    size_t resp_cap);

SPOCK_API int spock_dst_ctl_ping(spock_dst_ctl_t *ctl, char *resp_buf, size_t resp_cap);
SPOCK_API int spock_dst_ctl_time_advance(spock_dst_ctl_t *ctl, uint64_t ms);
SPOCK_API int spock_dst_ctl_time_jump(spock_dst_ctl_t *ctl, int64_t delta_ms);
SPOCK_API int spock_dst_ctl_vfs_power_loss(spock_dst_ctl_t *ctl);
SPOCK_API int spock_dst_ctl_vfs_corrupt(
    spock_dst_ctl_t *ctl,
    const char *path,
    uint64_t offset,
    uint64_t len);
SPOCK_API int spock_dst_ctl_net_partition(spock_dst_ctl_t *ctl, const char *a, const char *b);
SPOCK_API int spock_dst_ctl_net_heal(spock_dst_ctl_t *ctl);
SPOCK_API int spock_dst_ctl_faults_chaos(spock_dst_ctl_t *ctl, const char *intensity);
SPOCK_API int spock_dst_ctl_faults_clear(spock_dst_ctl_t *ctl);
SPOCK_API int spock_dst_ctl_trace_note(spock_dst_ctl_t *ctl, const char *note);

/* -------------------------------------------------------------------------- */
/* 5. `mode = drive` JSON Stdio Protocol Loop                                 */
/* -------------------------------------------------------------------------- */

typedef enum {
    SPOCK_DRIVE_TOOK = 0,
    SPOCK_DRIVE_REFUSED = 1,
    SPOCK_DRIVE_UNSUPPORTED = 2,
    SPOCK_DRIVE_ERROR = 3
} spock_drive_outcome_t;

typedef int (*spock_drive_reset_fn)(
    void *ctx,
    uint64_t run_id,
    uint64_t seed,
    const char *faults_json,
    char *state_json_out,
    size_t state_json_cap);

typedef spock_drive_outcome_t (*spock_drive_step_fn)(
    void *ctx,
    const char *action,
    const char *args_json,
    char *state_json_out,
    size_t state_json_cap,
    char *err_out,
    size_t err_cap);

SPOCK_API int spock_drive_run(
    FILE *in,
    FILE *out,
    void *ctx,
    spock_drive_reset_fn on_reset,
    spock_drive_step_fn on_step);

/* Short suffix after `::` (e.g. `"State::reserve"` -> `"reserve"`). */
SPOCK_API const char *spock_action_short_name(const char *action);

/* ========================================================================== */
/* Implementation                                                             */
/* ========================================================================== */

#ifdef SPOCK_TRACE_IMPLEMENTATION

static uint64_t spock__parse_u64(const char *s, uint64_t fallback) {
    if (!s || !*s) return fallback;
    char *end = NULL;
    errno = 0;
    unsigned long long v = strtoull(s, &end, 10);
    if (errno != 0 || end == s) return fallback;
    return (uint64_t)v;
}

static void spock__parse_faults(spock_dst_env_t *env, const char *json) {
    env->fault_count = 0;
    if (!json) return;
    const char *p = json;
    while (*p && env->fault_count < SPOCK_MAX_FAULTS) {
        while (*p && *p != '"') p++;
        if (*p != '"') break;
        p++;
        char key[SPOCK_FAULT_KEY_LEN];
        size_t klen = 0;
        while (*p && *p != '"') {
            if (*p == '\\' && p[1]) p++;
            if (klen + 1 < sizeof(key)) key[klen++] = *p;
            p++;
        }
        key[klen] = '\0';
        if (*p == '"') p++;
        while (*p && *p != ':') p++;
        if (*p != ':') break;
        p++;
        while (*p && isspace((unsigned char)*p)) p++;
        char *end = NULL;
        long val = strtol(p, &end, 10);
        if (end && end != p) {
            if (val < 0) val = 0;
            if (val > 100) val = 100;
            spock_fault_entry_t *e = &env->faults[env->fault_count++];
            memcpy(e->key, key, klen + 1);
            e->pct = (int)val;
            p = end;
        }
    }
}

SPOCK_API spock_dst_env_t spock_dst_env_from_strings(
    const char *seed_str,
    const char *steps_str,
    const char *faults_json,
    uint64_t default_seed,
    size_t default_steps) {
    spock_dst_env_t env;
    memset(&env, 0, sizeof(env));
    env.seed = spock__parse_u64(seed_str, default_seed);
    env.steps = (size_t)spock__parse_u64(steps_str, (uint64_t)default_steps);
    spock__parse_faults(&env, faults_json);
    return env;
}

SPOCK_API spock_dst_env_t spock_dst_env_read(uint64_t default_seed, size_t default_steps) {
    return spock_dst_env_from_strings(
        getenv("SPOCK_SEED"),
        getenv("SPOCK_STEPS"),
        getenv("SPOCK_FAULTS"),
        default_seed,
        default_steps);
}

SPOCK_API int spock_dst_env_fault_pct(const spock_dst_env_t *env, const char *name) {
    if (!env || !name) return 0;
    for (size_t i = 0; i < env->fault_count; i++) {
        if (strcmp(env->faults[i].key, name) == 0) return env->faults[i].pct;
    }
    return 0;
}

SPOCK_API bool spock_dst_env_has_fault(const spock_dst_env_t *env, const char *name) {
    return spock_dst_env_fault_pct(env, name) > 0;
}

SPOCK_API void spock_dst_rng_init(spock_dst_rng_t *rng, uint64_t seed) {
    rng->state = seed;
}

SPOCK_API uint64_t spock_dst_rng_u64(spock_dst_rng_t *rng) {
    rng->state += 0x9E3779B97F4A7C15ULL;
    uint64_t z = rng->state;
    z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ULL;
    z = (z ^ (z >> 27)) * 0x94D049BB133111EBULL;
    return z ^ (z >> 31);
}

SPOCK_API uint64_t spock_dst_rng_bound(spock_dst_rng_t *rng, uint64_t bound) {
    if (bound <= 1) return 0;
    return spock_dst_rng_u64(rng) % bound;
}

SPOCK_API int64_t spock_dst_rng_range(spock_dst_rng_t *rng, int64_t lo, int64_t hi_inclusive) {
    if (hi_inclusive <= lo) return lo;
    uint64_t span = (uint64_t)(hi_inclusive - lo) + 1ULL;
    return lo + (int64_t)(spock_dst_rng_u64(rng) % span);
}

SPOCK_API bool spock_dst_rng_bool(spock_dst_rng_t *rng) {
    return (spock_dst_rng_u64(rng) & 1ULL) != 0;
}

SPOCK_API bool spock_dst_rng_chance(spock_dst_rng_t *rng, int pct) {
    if (pct <= 0) return false;
    if (pct >= 100) return true;
    return (int)(spock_dst_rng_u64(rng) % 100ULL) < pct;
}

SPOCK_API size_t spock_json_escape(const char *src, char *dst, size_t dst_cap) {
    if (!dst || dst_cap == 0) return 0;
    size_t w = 0;
    if (!src) {
        dst[0] = '\0';
        return 0;
    }
    for (const unsigned char *p = (const unsigned char *)src; *p && w + 2 < dst_cap; p++) {
        unsigned char c = *p;
        if (c == '"' || c == '\\') {
            if (w + 3 > dst_cap) break;
            dst[w++] = '\\';
            dst[w++] = (char)c;
        } else if (c == '\n') {
            if (w + 3 > dst_cap) break;
            dst[w++] = '\\';
            dst[w++] = 'n';
        } else if (c == '\r') {
            if (w + 3 > dst_cap) break;
            dst[w++] = '\\';
            dst[w++] = 'r';
        } else if (c == '\t') {
            if (w + 3 > dst_cap) break;
            dst[w++] = '\\';
            dst[w++] = 't';
        } else if (c < 0x20) {
            if (w + 7 > dst_cap) break;
            w += (size_t)snprintf(dst + w, dst_cap - w, "\\u%04x", (unsigned)c);
        } else {
            dst[w++] = (char)c;
        }
    }
    dst[w] = '\0';
    return w;
}

SPOCK_API void spock_dst_emitter_init(spock_dst_emitter_t *em, FILE *out) {
    em->out = out ? out : stdout;
    em->flush_each = true;
}

SPOCK_API int spock_dst_emit_init(spock_dst_emitter_t *em, const char *state_json) {
    if (!em || !em->out || !state_json) return -1;
    int rc = fprintf(em->out, "{\"state\":%s}\n", state_json);
    if (em->flush_each) fflush(em->out);
    return rc < 0 ? -1 : 0;
}

SPOCK_API int spock_dst_emit_step(
    spock_dst_emitter_t *em,
    const char *action,
    const char *args_json,
    const char *state_json) {
    if (!em || !em->out || !action || !state_json) return -1;
    char esc_action[256];
    spock_json_escape(action, esc_action, sizeof(esc_action));
    int rc;
    if (args_json && *args_json) {
        rc = fprintf(
            em->out,
            "{\"action\":\"%s\",\"args\":%s,\"state\":%s}\n",
            esc_action,
            args_json,
            state_json);
    } else {
        rc = fprintf(
            em->out,
            "{\"action\":\"%s\",\"args\":[],\"state\":%s}\n",
            esc_action,
            state_json);
    }
    if (em->flush_each) fflush(em->out);
    return rc < 0 ? -1 : 0;
}

SPOCK_API int spock_dst_emit_step_noargs(
    spock_dst_emitter_t *em,
    const char *action,
    const char *state_json) {
    return spock_dst_emit_step(em, action, "[]", state_json);
}

SPOCK_API void spock_dst_ctl_open(spock_dst_ctl_t *ctl, const char *path_override) {
    memset(ctl, 0, sizeof(*ctl));
    const char *p = path_override;
    if (!p || !*p) p = getenv("SPOCK_CTL_PATH");
    if (!p || !*p) p = "/dev/spock_ctl";
    snprintf(ctl->path, sizeof(ctl->path), "%s", p);
    FILE *f = fopen(ctl->path, "r+");
    if (f) {
        ctl->available = true;
        fclose(f);
    } else {
        ctl->available = false;
    }
}

SPOCK_API bool spock_dst_ctl_is_available(const spock_dst_ctl_t *ctl) {
    return ctl && ctl->available;
}

SPOCK_API int spock_dst_ctl_call(
    spock_dst_ctl_t *ctl,
    const char *req_json,
    char *resp_buf,
    size_t resp_cap) {
    if (resp_buf && resp_cap > 0) resp_buf[0] = '\0';
    if (!ctl || !ctl->available || !req_json) return -1;
    FILE *f = fopen(ctl->path, "r+");
    if (!f) {
        ctl->available = false;
        return -1;
    }
    size_t len = strlen(req_json);
    if (fwrite(req_json, 1, len, f) != len) {
        fclose(f);
        return -1;
    }
    if (len == 0 || req_json[len - 1] != '\n') {
        fputc('\n', f);
    }
    fflush(f);
    rewind(f);
    int ok = 0;
    if (resp_buf && resp_cap > 0) {
        if (fgets(resp_buf, (int)resp_cap, f) == NULL) {
            resp_buf[0] = '\0';
        } else {
            size_t rlen = strlen(resp_buf);
            while (rlen > 0 && (resp_buf[rlen - 1] == '\n' || resp_buf[rlen - 1] == '\r')) {
                resp_buf[--rlen] = '\0';
            }
        }
    }
    fclose(f);
    return ok;
}

SPOCK_API int spock_dst_ctl_ping(spock_dst_ctl_t *ctl, char *resp_buf, size_t resp_cap) {
    return spock_dst_ctl_call(ctl, "{\"op\":\"ping\"}", resp_buf, resp_cap);
}

SPOCK_API int spock_dst_ctl_time_advance(spock_dst_ctl_t *ctl, uint64_t ms) {
    char req[128];
    snprintf(req, sizeof(req), "{\"op\":\"time.advance\",\"ms\":%llu}", (unsigned long long)ms);
    return spock_dst_ctl_call(ctl, req, NULL, 0);
}

SPOCK_API int spock_dst_ctl_time_jump(spock_dst_ctl_t *ctl, int64_t delta_ms) {
    char req[128];
    snprintf(req, sizeof(req), "{\"op\":\"time.jump\",\"delta_ms\":%lld}", (long long)delta_ms);
    return spock_dst_ctl_call(ctl, req, NULL, 0);
}

SPOCK_API int spock_dst_ctl_vfs_power_loss(spock_dst_ctl_t *ctl) {
    return spock_dst_ctl_call(ctl, "{\"op\":\"vfs.power_loss\"}", NULL, 0);
}

SPOCK_API int spock_dst_ctl_vfs_corrupt(
    spock_dst_ctl_t *ctl,
    const char *path,
    uint64_t offset,
    uint64_t len) {
    char esc[256];
    char req[512];
    spock_json_escape(path ? path : "", esc, sizeof(esc));
    snprintf(
        req,
        sizeof(req),
        "{\"op\":\"vfs.corrupt\",\"path\":\"%s\",\"offset\":%llu,\"len\":%llu}",
        esc,
        (unsigned long long)offset,
        (unsigned long long)len);
    return spock_dst_ctl_call(ctl, req, NULL, 0);
}

SPOCK_API int spock_dst_ctl_net_partition(spock_dst_ctl_t *ctl, const char *a, const char *b) {
    char ea[128], eb[128], req[384];
    spock_json_escape(a ? a : "", ea, sizeof(ea));
    spock_json_escape(b ? b : "", eb, sizeof(eb));
    snprintf(req, sizeof(req), "{\"op\":\"net.partition\",\"a\":\"%s\",\"b\":\"%s\"}", ea, eb);
    return spock_dst_ctl_call(ctl, req, NULL, 0);
}

SPOCK_API int spock_dst_ctl_net_heal(spock_dst_ctl_t *ctl) {
    return spock_dst_ctl_call(ctl, "{\"op\":\"net.heal\"}", NULL, 0);
}

SPOCK_API int spock_dst_ctl_faults_chaos(spock_dst_ctl_t *ctl, const char *intensity) {
    char ei[64], req[192];
    spock_json_escape(intensity ? intensity : "medium", ei, sizeof(ei));
    snprintf(req, sizeof(req), "{\"op\":\"faults.chaos\",\"intensity\":\"%s\"}", ei);
    return spock_dst_ctl_call(ctl, req, NULL, 0);
}

SPOCK_API int spock_dst_ctl_faults_clear(spock_dst_ctl_t *ctl) {
    return spock_dst_ctl_call(ctl, "{\"op\":\"faults.clear\"}", NULL, 0);
}

SPOCK_API int spock_dst_ctl_trace_note(spock_dst_ctl_t *ctl, const char *note) {
    char en[512], req[640];
    spock_json_escape(note ? note : "", en, sizeof(en));
    snprintf(req, sizeof(req), "{\"op\":\"trace.note\",\"note\":\"%s\"}", en);
    return spock_dst_ctl_call(ctl, req, NULL, 0);
}

SPOCK_API const char *spock_action_short_name(const char *action) {
    if (!action) return "";
    const char *sep = strstr(action, "::");
    while (sep) {
        action = sep + 2;
        sep = strstr(action, "::");
    }
    return action;
}

static bool spock__extract_json_string(const char *line, const char *field, char *out, size_t cap) {
    if (!line || !field || !out || cap == 0) return false;
    char needle[96];
    snprintf(needle, sizeof(needle), "\"%s\"", field);
    const char *p = strstr(line, needle);
    if (!p) return false;
    p += strlen(needle);
    while (*p && isspace((unsigned char)*p)) p++;
    if (*p != ':') return false;
    p++;
    while (*p && isspace((unsigned char)*p)) p++;
    if (*p != '"') return false;
    p++;
    size_t w = 0;
    while (*p && *p != '"') {
        if (*p == '\\' && p[1]) p++;
        if (w + 1 < cap) out[w++] = *p;
        p++;
    }
    out[w] = '\0';
    return true;
}

static uint64_t spock__extract_json_u64(const char *line, const char *field, uint64_t fallback) {
    char needle[96];
    snprintf(needle, sizeof(needle), "\"%s\"", field);
    const char *p = strstr(line, needle);
    if (!p) return fallback;
    p += strlen(needle);
    while (*p && isspace((unsigned char)*p)) p++;
    if (*p != ':') return fallback;
    p++;
    while (*p && isspace((unsigned char)*p)) p++;
    return spock__parse_u64(p, fallback);
}

static bool spock__extract_json_compound(
    const char *line,
    const char *field,
    char open_ch,
    char close_ch,
    char *out,
    size_t cap) {
    if (!line || !field || !out || cap == 0) return false;
    char needle[96];
    snprintf(needle, sizeof(needle), "\"%s\"", field);
    const char *p = strstr(line, needle);
    if (!p) return false;
    p += strlen(needle);
    while (*p && isspace((unsigned char)*p)) p++;
    if (*p != ':') return false;
    p++;
    while (*p && isspace((unsigned char)*p)) p++;
    if (*p != open_ch) return false;
    int depth = 0;
    bool in_str = false;
    size_t w = 0;
    while (*p) {
        char c = *p++;
        if (w + 1 < cap) out[w++] = c;
        if (in_str) {
            if (c == '\\' && *p) {
                if (w + 1 < cap) out[w++] = *p;
                p++;
            } else if (c == '"') {
                in_str = false;
            }
        } else {
            if (c == '"') in_str = true;
            else if (c == open_ch) depth++;
            else if (c == close_ch) {
                depth--;
                if (depth == 0) break;
            }
        }
    }
    out[w] = '\0';
    return depth == 0 && w > 0;
}

SPOCK_API int spock_drive_run(
    FILE *in,
    FILE *out,
    void *ctx,
    spock_drive_reset_fn on_reset,
    spock_drive_step_fn on_step) {
    if (!in) in = stdin;
    if (!out) out = stdout;
    char line[8192];
    char op[64];
    char action[256];
    char args_buf[4096];
    char faults_buf[1024];
    char state_buf[4096];
    char err_buf[512];
    char esc_err[1024];

    while (fgets(line, sizeof(line), in) != NULL) {
        if (!spock__extract_json_string(line, "op", op, sizeof(op))) continue;
        if (strcmp(op, "quit") == 0) {
            return 0;
        } else if (strcmp(op, "reset") == 0) {
            uint64_t run_id = spock__extract_json_u64(line, "run", 0);
            uint64_t seed = spock__extract_json_u64(line, "seed", 0);
            if (!spock__extract_json_compound(line, "faults", '{', '}', faults_buf, sizeof(faults_buf))) {
                snprintf(faults_buf, sizeof(faults_buf), "{}");
            }
            state_buf[0] = '\0';
            if (!on_reset || on_reset(ctx, run_id, seed, faults_buf, state_buf, sizeof(state_buf)) != 0) {
                fprintf(out, "{\"error\":\"reset failed\"}\n");
            } else {
                fprintf(out, "{\"state\":%s}\n", state_buf);
            }
            fflush(out);
        } else if (strcmp(op, "step") == 0) {
            action[0] = '\0';
            spock__extract_json_string(line, "action", action, sizeof(action));
            if (!spock__extract_json_compound(line, "args", '[', ']', args_buf, sizeof(args_buf))) {
                snprintf(args_buf, sizeof(args_buf), "[]");
            }
            state_buf[0] = '\0';
            err_buf[0] = '\0';
            spock_drive_outcome_t outcome = on_step
                ? on_step(ctx, action, args_buf, state_buf, sizeof(state_buf), err_buf, sizeof(err_buf))
                : SPOCK_DRIVE_UNSUPPORTED;
            if (outcome == SPOCK_DRIVE_ERROR) {
                spock_json_escape(err_buf[0] ? err_buf : "step error", esc_err, sizeof(esc_err));
                fprintf(out, "{\"error\":\"%s\"}\n", esc_err);
            } else if (outcome == SPOCK_DRIVE_UNSUPPORTED) {
                fprintf(out, "{\"outcome\":\"unsupported\",\"state\":%s}\n", state_buf[0] ? state_buf : "{}");
            } else if (outcome == SPOCK_DRIVE_REFUSED) {
                fprintf(out, "{\"outcome\":\"refused\",\"state\":%s}\n", state_buf[0] ? state_buf : "{}");
            } else {
                fprintf(out, "{\"outcome\":\"took\",\"state\":%s}\n", state_buf[0] ? state_buf : "{}");
            }
            fflush(out);
        }
    }
    return 0;
}

#endif /* SPOCK_TRACE_IMPLEMENTATION */

#ifdef __cplusplus
}
#endif

#endif /* SPOCK_TRACE_H */
