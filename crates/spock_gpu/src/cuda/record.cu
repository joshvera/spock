// Exact recording BFS. All function calls have one thread per state or
// candidate. Boundaries between launches publish the previous pass's writes.
struct LiveTable {
    uint* states;
    uint* slots;
    Status* status;
    uint mask;
    uint count;
};

struct Candidate {
    uint edge;
    uint owner;
    uint slot;
    uint sid;
};

struct LiveChunk {
    uint* src;
    uint* dst;
    uint* bits;
    uint* candidates;
    Candidate* pending;
    uint lo;
    uint len;
    uint edge_base;
    uint limit;
};

__device__ inline uint live_gid() {
    return block_id_x() * block_dim_x() + thread_id_x();
}

__device__ inline bool live_equal(const uint* a, const uint* b) {
    for (uint i = 0u; i < STATE_WORDS; ++i) if (a[i] != b[i]) return false;
    return true;
}

// Reserve consecutive indices for the lanes emitting this kind of record.
__device__ inline uint live_index(uint* count) {
    uint mask = active_mask();
    uint lane = lane_id();
    uint first = ctz(mask);
    uint base = 0u;
    if (lane == first) base = atomic_add32(count, popcount(mask));
    return shfl_idx32(mask, base, first) + popcount(mask & ((1u << lane) - 1u));
}

extern "C" __global__ void live_rehash(LiveTable t) {
    uint sid = live_gid();
    if (sid >= t.count) return;
    const uint* state = t.states + size_t(sid) * STATE_WORDS;
    uint slot = hash_state(state) & t.mask;
    for (;;) {
        uint old = cas32(t.slots + slot, 0u, sid + 1u);
        if (old == 0u) return;
        // The engine supplies distinct seeds. Reject duplicates from a
        // direct caller instead of counting one state under two ids.
        if (live_equal(state, t.states + size_t(old - 1u) * STATE_WORDS)) {
            record_fault(t.status, 7u, 0u);
            return;
        }
        slot = (slot + 1u) & t.mask;
    }
}

struct LiveSink {
    LiveTable t;
    LiveChunk chunk;
    uint sid;
    const uint* cur;

    __device__ inline void emit(const uint* next, uint& flags, bool& aborted) {
        // run_actions counts every generated state. Record only non-stutters:
        // the product checker applies stuttering with its own polarity.
        if (live_equal(cur, next)) return;
        uint bits = live_eval_step(cur, next, flags);
        if (flags != 0u) {
            record_fault(t.status, fault_code_for(flags), 0u);
            aborted = true;
            return;
        }
        uint i = live_index(&t.status->next_count);
        if (i >= chunk.limit) {
            record_fault(t.status, 6u, 0u);
            aborted = true;
            return;
        }
        uint edge = chunk.edge_base + i;
        chunk.src[edge] = sid;
        chunk.bits[edge] = bits;
        // The table is read-only for this entire pass. Known destinations
        // bypass the candidate buffers, especially when Init covers the graph.
        uint slot = hash_state(next) & t.mask;
        for (;;) {
            uint entry = t.slots[slot];
            if (entry == 0u) break;
            if (live_equal(next, t.states + size_t(entry - 1u) * STATE_WORDS)) {
                chunk.dst[edge] = entry - 1u;
                return;
            }
            slot = (slot + 1u) & t.mask;
        }
        uint c = live_index(&t.status->cand_count);
        chunk.pending[c].edge = edge;
        for (uint w = 0u; w < STATE_WORDS; ++w)
            chunk.candidates[size_t(c) * STATE_WORDS + w] = next[w];
    }

    __device__ inline void finish(uint&, bool&) {}
};

extern "C" __global__ void live_expand(LiveTable t, LiveChunk chunk) {
    uint i = live_gid();
    uint generated = 0u;
    if (i < chunk.len) {
        uint sid = chunk.lo + i;
        uint cur[STATE_WORDS];
        for (uint w = 0u; w < STATE_WORDS; ++w)
            cur[w] = t.states[size_t(sid) * STATE_WORDS + w];
        LiveSink sink = {t, chunk, sid, cur};
        run_actions(cur, t.status, generated, sink);
    }
    // A chunk's maximum generated count is bounded by chunk.limit.
    uint n = warp_sum(generated);
    if (lane_id() == 0u && n) atomic_add32(&t.status->gen_lo, n);
}

// Only misses enter this kernel. The table can be larger than it was during
// expansion, but its stored states have not changed. A high bit identifies a
// pending record in the immutable candidate array. Probe through collisions,
// compare every word, and never wait for another thread to publish a state.
extern "C" __global__ void live_claim(LiveTable t, LiveChunk chunk) {
    uint i = live_gid();
    if (i >= t.status->cand_count) return;
    const uint* state = chunk.candidates + size_t(i) * STATE_WORDS;
    uint slot = hash_state(state) & t.mask;
    for (;;) {
        uint old = cas32(t.slots + slot, 0u, 0x80000000u | i);
        if (old == 0u) break;
        if ((old & 0x80000000u) != 0u) {
            uint owner = old & 0x7fffffffu;
            if (live_equal(state, chunk.candidates + size_t(owner) * STATE_WORDS)) {
                chunk.pending[i].owner = owner;
                return;
            }
        }
        slot = (slot + 1u) & t.mask;
    }
    uint sid = t.count + live_index(&t.status->batch_wins);
    chunk.pending[i].owner = i;
    chunk.pending[i].slot = slot;
    chunk.pending[i].sid = sid;
    uint local[STATE_WORDS];
    for (uint w = 0u; w < STATE_WORDS; ++w)
        t.states[size_t(sid) * STATE_WORDS + w] = local[w] = state[w];
    uint flags = 0u;
    int inv = check_invariants(local, flags);
    if (flags != 0u) record_fault(t.status, fault_code_for(flags), 0u);
    else if (inv >= 0) record_fault(t.status, 1u, uint(inv));
}

extern "C" __global__ void live_commit(LiveTable t, LiveChunk chunk) {
    uint i = live_gid();
    if (i >= t.status->cand_count) return;
    uint owner = chunk.pending[i].owner;
    uint sid = chunk.pending[owner].sid;
    if (i == owner) t.slots[chunk.pending[i].slot] = sid + 1u;
    chunk.dst[chunk.pending[i].edge] = sid;
}

extern "C" __global__ void live_label(LiveTable t, uint* state_bits) {
    uint sid = live_gid();
    if (sid >= t.count) return;
    uint state[STATE_WORDS];
    for (uint w = 0u; w < STATE_WORDS; ++w)
        state[w] = t.states[size_t(sid) * STATE_WORDS + w];
    uint flags = 0u;
    state_bits[sid] = live_eval_state(state, flags);
    if (flags != 0u) record_fault(t.status, fault_code_for(flags), 0u);
}
