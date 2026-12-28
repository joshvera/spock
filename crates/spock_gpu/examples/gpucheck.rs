// Red-team driver for spock_gpu (RFD0010): checks one model with the CPU engine and with
// spock_gpu's packed CPU and native GPU backends, and prints one JSON line per backend with the
// backend's RAW verdict (before spock_gpu::check would replay a violation on the CPU, which hides
// every wrong GPU violation; packed shares the lowering, so it agrees with the GPU on lowering
// bugs). The packed and GPU rows retry int widths and Seq capacities as check_with_options does.
//
//   cargo gc build --release -p spock_gpu --example gpucheck    # target/release/examples/gpucheck
//
//   gpucheck FILE [--model M] [--backends cpu,packed,metal,cuda,api,lower] [--workers N]
//            [--dump-msl PREFIX] [--safety-only] [--drop-step-properties] [--max-distinct N]
//
// `metal` and `cuda` both run spock_gpu::run_native_gpu, which is Metal on macOS and CUDA on Linux:
// the name only labels the row. `api` runs spock_gpu::check(Backend::Auto) itself, with the CPU
// replay, as `spock check --gpu` does. `lower` prints the layout without running anything (at
// int_bits 8, so its total_bits can be wider than a run's). `--dump-msl PREFIX` writes
// PREFIX.<int_bits>.metal, below 63 bits PREFIX.<int_bits>.scatter.metal, and
// PREFIX.<int_bits>.slabpart.metal (the 2,048-partition SLAB, from 08618aa).
//
// Outcomes: ok, invariant:NAME@DEPTH, property:NAME@DEPTH, deadlock@DEPTH, error:<message>,
// eval_error, int_overflow, seq_overflow, max_distinct, overflow_32, set_domain (check() falls back
// to the CPU for the last two); or a row with ineligible, pack_error, run_error or seed_done (the
// engine decided the model at its initial states). The cpu row's @DEPTH is the trace length in
// states, the GPU rows' the BFS level: they agree. GPU rows give counts only for ok and
// max_distinct. spock_gpu's API moves fast: when it no longer builds, mirror check_with_options
// again.
use std::time::Instant;

use spock_engine::{Options, Outcome, Seed};
use spock_gpu::eval::{PackedOutcome, run_packed_cpu};
use spock_gpu::layout::PackError;
use spock_gpu::lower::lower;

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn tag(o: &Outcome) -> String {
    match o {
        Outcome::Ok => "ok".into(),
        Outcome::AssumptionViolated { name } => format!("assumption:{name}"),
        Outcome::ContractViolated { name, trace, .. } => format!("contract:{name}@{}", trace.len()),
        Outcome::InvariantViolated { name, trace } => format!("invariant:{name}@{}", trace.len()),
        Outcome::PropertyViolated { name, trace } => format!("property:{name}@{}", trace.len()),
        Outcome::TemporalViolated { name, .. } => format!("temporal:{name}"),
        Outcome::Deadlock { trace } => format!("deadlock@{}", trace.len()),
        Outcome::Error { message, .. } => format!("error:{}", message.lines().next().unwrap_or("")),
    }
}

fn raw_tag(o: &PackedOutcome) -> (String, Option<(u64, u64, u32)>) {
    match o {
        PackedOutcome::Ok { distinct, generated, depth } => {
            ("ok".into(), Some((*distinct, *generated, *depth)))
        }
        PackedOutcome::InvariantViolated { name, depth } => {
            (format!("invariant:{name}@{depth}"), None)
        }
        PackedOutcome::StepPropertyViolated { name, depth } => {
            (format!("property:{name}@{depth}"), None)
        }
        PackedOutcome::Deadlock { depth } => (format!("deadlock@{depth}"), None),
        PackedOutcome::LivenessViolation { distinct, generated, depth } => {
            ("liveness_violation".into(), Some((*distinct, *generated, *depth)))
        }
        PackedOutcome::IntOverflow => ("int_overflow".into(), None),
        PackedOutcome::SeqOverflow => ("seq_overflow".into(), None),
        // check() falls back to the CPU at once (Ineligible: "runtime set element exceeded finite GPU bitset domain").
        PackedOutcome::SetDomainExceeded => ("set_domain".into(), None),
        PackedOutcome::EvalError => ("eval_error".into(), None),
        // check() falls back to the CPU at once (Ineligible: "a loop with runtime bounds exceeded
        // the GPU per-thread loop budget"): fault 10, since ae92daa (P1-W).
        PackedOutcome::LoopBudgetExceeded => ("loop_budget".into(), None),
        PackedOutcome::MaxDistinctExceeded { distinct, generated, depth } => {
            ("max_distinct".into(), Some((*distinct, *generated, *depth)))
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let file = args.get(1).expect("usage: gpucheck FILE [--model M] [--backends ..] [--workers N]");
    let mut model: Option<String> = None;
    let mut backends = "cpu,packed,metal".to_owned();
    let mut workers = 4usize;
    let mut dump_msl: Option<String> = None;
    let mut safety_only = false;
    let mut drop_step_props = false;
    let mut max_distinct: Option<u64> = None;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--model" => {
                model = Some(args[i + 1].clone());
                i += 2;
            }
            "--backends" => {
                backends = args[i + 1].clone();
                i += 2;
            }
            "--workers" => {
                workers = args[i + 1].parse().unwrap();
                i += 2;
            }
            "--dump-msl" => {
                dump_msl = Some(args[i + 1].clone());
                i += 2;
            }
            // Drop the model's temporal properties for every backend, so the CPU engine and the
            // GPU check the same safety-only model (spock_gpu's skip_liveness drops them on the
            // GPU side only).
            "--safety-only" => {
                safety_only = true;
                i += 1;
            }
            // Also drop step properties (and with them the refinement checks), as
            // tests/parity.rs bench_ewd998_n4 does to match warpspec.
            "--drop-step-properties" => {
                drop_step_props = true;
                i += 1;
            }
            "--max-distinct" => {
                max_distinct = Some(args[i + 1].parse().unwrap());
                i += 2;
            }
            other => panic!("unknown arg {other}"),
        }
    }
    let src = std::fs::read_to_string(file).expect("read spec");
    let mut program = match spock_types::load(file, &src, model.as_deref()) {
        Ok(p) => p,
        Err(d) => {
            println!("{{\"backend\":\"load\",\"error\":{}}}", esc(&d.render(file, &src)));
            std::process::exit(2);
        }
    };
    let had_properties = program.model.properties.len();
    let had_step_props = program.model.step_properties.len();
    if safety_only {
        program.model.properties.clear();
    }
    if drop_step_props {
        program.model.step_properties.clear();
    }
    let opts = Options { workers, progress: false, max_distinct, ..Options::default() };
    let mname = program.model.name.clone();
    let head = format!(
        "\"file\":{},\"model\":{}{}{}",
        esc(file),
        esc(&mname),
        if safety_only && had_properties > 0 {
            format!(",\"dropped_properties\":{had_properties}")
        } else {
            String::new()
        },
        if drop_step_props && had_step_props > 0 {
            format!(",\"dropped_step_properties\":{had_step_props}")
        } else {
            String::new()
        }
    );

    for b in backends.split(',') {
        match b {
            "cpu" => {
                let t = Instant::now();
                let r = spock_engine::check(&program, &opts);
                println!(
                    "{{{head},\"backend\":\"cpu\",\"outcome\":{},\"distinct\":{},\"generated\":{},\"depth\":{},\"ms\":{:.1}}}",
                    esc(&tag(&r.outcome)),
                    r.distinct,
                    r.generated,
                    r.depth,
                    t.elapsed().as_secs_f64() * 1e3
                );
            }
            "api" => {
                let t = Instant::now();
                let res = spock_gpu::check(&program, &opts, spock_gpu::Backend::Auto);
                let ms = t.elapsed().as_secs_f64() * 1e3;
                match res {
                    Ok(spock_gpu::GpuCheckResult::Checked {
                        report,
                        int_bits,
                        replayed_on_cpu,
                        ..
                    }) => println!(
                        "{{{head},\"backend\":\"api\",\"outcome\":{},\"distinct\":{},\"generated\":{},\"depth\":{},\"int_bits\":{int_bits},\"replayed\":{replayed_on_cpu},\"ms\":{ms:.1}}}",
                        esc(&tag(&report.outcome)),
                        report.distinct,
                        report.generated,
                        report.depth
                    ),
                    Ok(spock_gpu::GpuCheckResult::Ineligible(e)) => println!(
                        "{{{head},\"backend\":\"api\",\"ineligible\":{},\"ms\":{ms:.1}}}",
                        esc(&e.reason)
                    ),
                    Err(e) => println!(
                        "{{{head},\"backend\":\"api\",\"api_error\":{},\"ms\":{ms:.1}}}",
                        esc(&e)
                    ),
                }
            }
            "lower" => {
                let seed = spock_engine::seed(&program, &opts);
                let Seed::Ready { consts, init_states, .. } = seed else {
                    println!("{{{head},\"backend\":\"lower\",\"seed_done\":true}}");
                    continue;
                };
                match lower(&program, &consts, &init_states, 8, 3, true) {
                    Ok(p) => {
                        let kernel = if p.layout.total_bits <= 52 {
                            "quot32"
                        } else if p.layout.total_bits <= 62 {
                            "inline62"
                        } else {
                            "slab"
                        };
                        let fields: Vec<String> = p
                            .layout
                            .fields
                            .iter()
                            .map(|f| format!("{}:{}", f.name, f.ty.bits()))
                            .collect();
                        println!(
                            "{{{head},\"backend\":\"lower\",\"total_bits\":{},\"words\":{},\"actions\":{},\"kernel\":\"{kernel}\",\"init_states\":{},\"fields\":{}}}",
                            p.layout.total_bits,
                            p.layout.words,
                            p.actions.len(),
                            init_states.len(),
                            esc(&fields.join(" "))
                        );
                    }
                    Err(e) => println!(
                        "{{{head},\"backend\":\"lower\",\"ineligible\":{}}}",
                        esc(&e.reason)
                    ),
                }
            }
            "packed" | "metal" | "cuda" => {
                let t0 = Instant::now();
                let seed = spock_engine::seed(&program, &opts);
                let (consts, init_states, init_generated) = match seed {
                    Seed::Done(r) => {
                        println!(
                            "{{{head},\"backend\":\"{b}\",\"seed_done\":{},\"distinct\":{},\"generated\":{},\"depth\":{}}}",
                            esc(&tag(&r.outcome)),
                            r.distinct,
                            r.generated,
                            r.depth
                        );
                        continue;
                    }
                    Seed::Ready { consts, init_states, init_generated } => {
                        (consts, init_states, init_generated)
                    }
                };
                let seed_ms = t0.elapsed().as_secs_f64() * 1e3;
                let mut tries = Vec::new();
                let mut printed = false;
                // Mirrors spock_gpu::check_with_options: int widths (unsigned-3 first when the
                // program prefers it) and Seq capacities widen independently.
                let int_widths: &[u32] =
                    if spock_gpu::lower::program_prefers_unsigned3(&program, &init_states) {
                        &[3, 6, 8, 16, 32]
                    } else {
                        &[6, 8, 16, 32]
                    };
                const SEQ_CAPS: [u32; 4] = [3, 7, 15, 31];
                let (mut int_idx, mut seq_idx) = (0usize, 0usize);
                loop {
                    let int_bits = int_widths[int_idx];
                    let seq_cap = SEQ_CAPS[seq_idx];
                    let tl = Instant::now();
                    let prog = match lower(
                        &program,
                        &consts,
                        &init_states,
                        int_bits,
                        seq_cap,
                        false,
                    ) {
                        Ok(p) => p,
                        Err(e) => {
                            println!(
                                "{{{head},\"backend\":\"{b}\",\"ineligible\":{},\"int_bits\":{int_bits}}}",
                                esc(&e.reason)
                            );
                            printed = true;
                            break;
                        }
                    };
                    let lower_ms = tl.elapsed().as_secs_f64() * 1e3;
                    if let Some(p) = &dump_msl {
                        std::fs::write(
                            format!("{p}.{int_bits}.metal"),
                            spock_gpu::msl::emit_msl(&prog).unwrap_or_else(|e| format!("// {e}\n")),
                        )
                        .unwrap();
                        // 3753385: the partitioned scatter kernels are a second library, compiled
                        // only when the table passes 64 MiB.
                        let bits = prog.layout.total_bits;
                        if bits <= 52 {
                            std::fs::write(
                                format!("{p}.{int_bits}.scatter.metal"),
                                spock_gpu::msl::emit_msl_quot32_scatter(&prog)
                                    .unwrap_or_else(|e| format!("// {e}\n")),
                            )
                            .unwrap();
                        } else if bits <= 62 {
                            std::fs::write(
                                format!("{p}.{int_bits}.scatter.metal"),
                                spock_gpu::msl::emit_msl_inline62_scatter(&prog)
                                    .unwrap_or_else(|e| format!("// {e}\n")),
                            )
                            .unwrap();
                        }
                        // 08618aa: the 2,048-partition SLAB is a third library, the one every
                        // cascade ends in, and the flat SLAB's handoff above 4M states.
                        std::fs::write(
                            format!("{p}.{int_bits}.slabpart.metal"),
                            spock_gpu::msl::emit_msl_slab_partitioned(&prog)
                                .unwrap_or_else(|e| format!("// {e}\n")),
                        )
                        .unwrap();
                    }
                    let mut init_packed = Vec::new();
                    let mut overflow = false;
                    let mut seq_over = false;
                    let mut bad: Option<String> = None;
                    for st in &init_states {
                        match prog.layout.pack_state(st) {
                            Ok(w) => init_packed.push(w),
                            Err(PackError::IntOverflow { .. }) => {
                                overflow = true;
                                break;
                            }
                            Err(PackError::SeqOverflow { .. }) => {
                                seq_over = true;
                                break;
                            }
                            Err(e) => {
                                bad = Some(format!("{e:?}"));
                                break;
                            }
                        }
                    }
                    if let Some(e) = bad {
                        println!(
                            "{{{head},\"backend\":\"{b}\",\"pack_error\":{},\"int_bits\":{int_bits},\"seq_cap\":{seq_cap}}}",
                            esc(&e)
                        );
                        printed = true;
                        break;
                    }
                    if overflow {
                        tries.push(format!("{int_bits}/{seq_cap}:init_overflow"));
                        if int_idx + 1 < int_widths.len() {
                            int_idx += 1;
                            continue;
                        }
                        break;
                    }
                    if seq_over {
                        tries.push(format!("{int_bits}/{seq_cap}:init_seq_overflow"));
                        if seq_idx + 1 < SEQ_CAPS.len() {
                            seq_idx += 1;
                            continue;
                        }
                        break;
                    }
                    let tb = Instant::now();
                    let (out, extra) = if b == "packed" {
                        (
                            run_packed_cpu(&prog, &init_packed, init_generated, max_distinct),
                            String::new(),
                        )
                    } else {
                        match spock_gpu::run_native_gpu(
                            &prog,
                            &init_packed,
                            init_generated,
                            max_distinct,
                        ) {
                            Ok((o, st)) => (
                                o,
                                format!(
                                    ",\"compile_ms\":{:.1},\"bfs_ms\":{:.1},\"expand_ms\":{:.1},\"claim_ms\":{:.1},\"rehash_ms\":{:.1},\"levels\":{},\"rehashes\":{},\"table_cap\":{}",
                                    st.compile_ms,
                                    st.bfs_ms,
                                    st.expand_ms,
                                    st.claim_ms,
                                    st.rehash_ms,
                                    st.levels,
                                    st.rehashes,
                                    st.table_cap
                                ),
                            ),
                            Err(e) => {
                                println!(
                                    "{{{head},\"backend\":\"{b}\",\"run_error\":{},\"int_bits\":{int_bits}}}",
                                    esc(&e)
                                );
                                printed = true;
                                break;
                            }
                        }
                    };
                    let run_ms = tb.elapsed().as_secs_f64() * 1e3;
                    let (t, counts) = raw_tag(&out);
                    if t == "int_overflow" {
                        tries.push(format!("{int_bits}/{seq_cap}:overflow@{run_ms:.0}ms"));
                        if int_idx + 1 < int_widths.len() {
                            int_idx += 1;
                            continue;
                        }
                        break;
                    }
                    if t == "seq_overflow" {
                        tries.push(format!("{int_bits}/{seq_cap}:seq_overflow@{run_ms:.0}ms"));
                        if seq_idx + 1 < SEQ_CAPS.len() {
                            seq_idx += 1;
                            continue;
                        }
                        break;
                    }
                    let c = counts.map_or(String::new(), |(d, g, dp)| {
                        format!(",\"distinct\":{d},\"generated\":{g},\"depth\":{dp}")
                    });
                    println!(
                        "{{{head},\"backend\":\"{b}\",\"outcome\":{}{c},\"int_bits\":{int_bits},\"seq_cap\":{seq_cap},\"words\":{},\"total_bits\":{},\"actions\":{},\"tries\":{},\"seed_ms\":{seed_ms:.1},\"lower_ms\":{lower_ms:.1},\"ms\":{run_ms:.1}{extra}}}",
                        esc(&t),
                        prog.layout.words,
                        prog.layout.total_bits,
                        prog.actions.len(),
                        esc(&tries.join(" "))
                    );
                    printed = true;
                    break;
                }
                if !printed {
                    // Every width and capacity tried: check() would report Ineligible here.
                    println!(
                        "{{{head},\"backend\":\"{b}\",\"outcome\":\"overflow_32\",\"tries\":{}}}",
                        esc(&tries.join(" "))
                    );
                }
            }
            other => panic!("unknown backend {other}"),
        }
    }
}
