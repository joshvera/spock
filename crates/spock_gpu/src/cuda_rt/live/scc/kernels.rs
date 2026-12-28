//! Share the model-independent reachability, trimming, coloring and fairness
//! kernels with Metal. Only kernel bindings and GPU intrinsics differ.

use super::CuDevicePtr;
use crate::{cuda::CUDA_PREAMBLE, live_scc::LiveSccParams, msl::emit_msl_liveness_scc};

// Keep the CUDA argument layout in one place. Bind by name rather than relying
// on the different parameter positions of the individual Metal kernels.
macro_rules! buffers {
    ($($name:ident),+ $(,)?) => {
        #[repr(C)]
        #[derive(Default)]
        pub(super) struct Buffers {
            $(pub(super) $name: CuDevicePtr,)+
            pub(super) n_init: u32,
            pub(super) initial_mask: u32,
        }
        const DECL: &str = concat!(
            "struct Buffers {\n",
            $("    uint *", stringify!($name), ";\n",)+
            "    uint n_init, initial_mask;\n};\n"
        );
    };
}

buffers!(
    edge_src,
    edge_dst,
    edge_bits,
    state_bits,
    active,
    label,
    color,
    rev_mark,
    scc_count,
    scc_acc,
    scc_wf_dis,
    scc_wf_tk,
    scc_sf_en,
    scc_sf_tk,
    scc_cycle,
    scc_prune_sf,
    act_edges,
    out_edges,
    ctrl,
);

const CUDA_INTRINSICS: &str = r#"
__device__ inline uint atomic_fetch_or_explicit(uint *p, uint val, int) {
    uint old;
    asm volatile("atom.global.or.b32 %0, [%1], %2;" : "=r"(old) : "l"(p), "r"(val) : "memory");
    return old;
}
__device__ inline uint atomic_fetch_max_explicit(uint *p, uint val, int) {
    uint old;
    asm volatile("atom.global.max.u32 %0, [%1], %2;" : "=r"(old) : "l"(p), "r"(val) : "memory");
    return old;
}
__device__ inline uint atomic_load_explicit(const uint *p, int) {
    uint v;
    asm volatile("ld.relaxed.gpu.global.u32 %0, [%1];" : "=r"(v) : "l"(p) : "memory");
    return v;
}
__device__ inline void atomic_store_explicit(uint *p, uint val, int) {
    asm volatile("st.relaxed.gpu.global.u32 [%0], %1;" :: "l"(p), "r"(val) : "memory");
}
#define memory_order_relaxed 0
#define atomic_fetch_add_explicit(p, v, order) atomic_add32(p, v)
#define simd_prefix_exclusive_sum(v) warp_prefix_exclusive_sum(v)
#define simd_sum(v) warp_sum(v)
#define simd_is_first() (lane_id() == 0u)
#define simd_broadcast_first(v) warp_broadcast_first(v)
"#;

const SEED: &str = r#"
extern "C" __global__ void live_scc_seed(Buffers b, LiveSccParams sp) {
    uint gid = block_id_x() * block_dim_x() + thread_id_x();
    if (gid >= sp.n_verts) return;
    uint s = gid / sp.n_auto;
    uint q = gid % sp.n_auto;
    b.active[gid] = (s < b.n_init) && ((b.initial_mask >> q) & 1u);
    b.label[gid] = 0u;
}
"#;

pub(super) fn source() -> Result<String, String> {
    use std::fmt::Write;
    let mut src = CUDA_PREAMBLE.to_owned();
    src.push_str(CUDA_INTRINSICS);
    src.push_str(DECL);
    let mut blocks = emit_msl_liveness_scc().split("\nkernel void ");
    let (_, helpers) = blocks
        .next()
        .unwrap()
        .split_once("using namespace metal;")
        .ok_or("missing shared SCC preamble")?;
    src.push_str(
        &helpers
            .replace("constant LiveSccParams&", "const LiveSccParams&")
            .replace("\ninline ", "\n__device__ inline "),
    );
    writeln!(src, "static_assert(sizeof(Buffers) == {}, \"buffer ABI\");", size_of::<Buffers>())
        .unwrap();
    writeln!(
        src,
        "static_assert(sizeof(LiveSccParams) == {}, \"automaton ABI\");",
        size_of::<LiveSccParams>()
    )
    .unwrap();
    src.push_str(SEED);

    // Replace the Metal binding list, leaving each kernel body intact. A
    // new or renamed buffer must also be present in Buffers to compile.
    let recurrence = include_str!("../../../metal_recurrence.metal");
    for block in blocks.chain(recurrence.split("\nkernel void ").skip(1)) {
        let (signature, body) = block.split_once("\n{").ok_or("invalid SCC kernel")?;
        let (name, params) = signature.split_once('(').ok_or("missing SCC parameter list")?;
        writeln!(src, "extern \"C\" __global__ void {name}(Buffers b, LiveSccParams sp) {{")
            .unwrap();
        src.push_str("    uint gid = block_id_x() * block_dim_x() + thread_id_x();\n");
        // Before compaction the active-edge slot holds the path length.
        match name {
            "live_path_step" => src
                .push_str("    uint e = gid, edges = sp.n_edges, round_id = sp.n_active_edges;\n"),
            "live_possible_acceptance" => {
                src.push_str("    uint s = gid, rounds = sp.n_active_edges;\n")
            }
            _ => {}
        }
        for param in params.lines().map(str::trim).filter(|line| line.starts_with("device ")) {
            let (decl, _) = param.split_once("[[buffer(").ok_or("missing SCC buffer binding")?;
            let field = decl.split_whitespace().last().ok_or("missing SCC buffer name")?;
            let storage = match field {
                "deg_flags" => "rev_mark", // trim and coloring have disjoint lifetimes
                "in_edges" => "act_edges",
                "src" => "edge_src",
                "dst" => "edge_dst",
                "rank" => "rev_mark",
                "possible" => "ctrl",
                _ => field,
            };
            writeln!(src, "    uint *const {field} = b.{storage};").unwrap();
        }
        src.push_str(body);
        src.push('\n');
    }
    Ok(src)
}
