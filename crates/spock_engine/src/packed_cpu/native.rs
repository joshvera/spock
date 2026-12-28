//! A compiled successor list and invariant predicate. No callbacks into the VM.
use crate::packed::lower::{FieldWrite, PBinOp, PExpr, PreStep};
use crate::packed_cpu::validate::Plan;
use cranelift_codegen::{
    ir::{AbiParam, BlockArg, InstBuilder, MemFlagsData, Value, condcodes::IntCC, types::I64},
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module, default_libcall_names};

type Expand = unsafe extern "C" fn(*const u64, usize, *mut u64, *mut usize) -> usize;
type Holds = unsafe extern "C" fn(u64) -> u64;

pub(super) struct Kernel {
    module: Option<JITModule>,
    expand: Expand,
    holds: Holds,
    bound: usize,
}

impl Drop for Kernel {
    fn drop(&mut self) {
        if let Some(module) = self.module.take() {
            // SAFETY: generated functions are private and cannot outlive this object.
            unsafe { module.free_memory() }
        }
    }
}

impl Kernel {
    pub(super) fn compile(plan: &Plan<'_>) -> Result<Self, String> {
        let mut flags = settings::builder();
        flags.set("opt_level", "speed").map_err(|e| e.to_string())?;
        let isa = cranelift_native::builder()
            .map_err(str::to_owned)?
            .finish(settings::Flags::new(flags))
            .map_err(|e| e.to_string())?;
        let mut module = JITModule::new(JITBuilder::with_isa(isa, default_libcall_names()));
        let mut define = |name: &str, expand: bool| {
            let mut ctx = module.make_context();
            ctx.func.signature = module.make_signature();
            let sig = &mut ctx.func.signature;
            sig.params.push(AbiParam::new(I64));
            if expand {
                sig.params.extend([AbiParam::new(I64); 3]);
            }
            sig.returns.push(AbiParam::new(I64));
            let id =
                module.declare_function(name, Linkage::Local, sig).map_err(|e| e.to_string())?;
            let mut fb = FunctionBuilderContext::new();
            let mut b = FunctionBuilder::new(&mut ctx.func, &mut fb);
            let entry = b.create_block();
            b.append_block_params_for_function_params(entry);
            b.switch_to_block(entry);
            let state = b.block_params(entry)[0];
            let result = if expand {
                let n = b.block_params(entry)[1];
                let out = b.block_params(entry)[2];
                let ends = b.block_params(entry)[3];
                block(&mut b, plan, state, n, out, ends)?
            } else {
                let mut ok = b.ins().iconst(I64, 1);
                for (_, inv) in &plan.program().invariants {
                    let test = expr(&mut b, state, inv)?;
                    ok = b.ins().band(ok, test);
                }
                ok
            };
            b.ins().return_(&[result]);
            b.seal_all_blocks();
            b.finalize(module.target_config());
            module.define_function(id, &mut ctx).map_err(|e| format!("{e:?}"))?;
            Ok::<_, String>(id)
        };
        let next = define("packed_next", true)?;
        let check = define("packed_invariants", false)?;
        module.finalize_definitions().map_err(|e| e.to_string())?;
        // SAFETY: the compiled ABI is the platform C ABI with 64-bit words and
        // pointers on x86-64 Linux. Both functions live in the retained module.
        let expand = unsafe {
            std::mem::transmute::<*const u8, Expand>(module.get_finalized_function(next))
        };
        let holds = unsafe {
            std::mem::transmute::<*const u8, Holds>(module.get_finalized_function(check))
        };
        Ok(Self { module: Some(module), expand, holds, bound: plan.program().actions.len() })
    }

    /// Produce contiguous runs of successors and their exclusive end offsets.
    pub(super) fn expand<'a>(
        &self,
        parents: &[u64],
        out: &'a mut [u64],
        ends: &mut [usize],
    ) -> Option<&'a [u64]> {
        if parents.is_empty() || parents.len() > BLOCK {
            return None;
        }
        let dst = out.get_mut(..parents.len().checked_mul(self.bound)?)?;
        let offsets = ends.get_mut(..parents.len())?;
        // SAFETY: the counted loop reads one parent and writes one offset per
        // iteration. The validator bounds every guard to 0 or 1, so even
        // predicated action i of parent p writes at most slot p * bound + i,
        // strictly below parents.len() * bound. The three disjoint slices
        // cover their maximum access.
        let n = unsafe {
            (self.expand)(parents.as_ptr(), parents.len(), dst.as_mut_ptr(), offsets.as_mut_ptr())
        };
        dst.get(..n)
    }
    pub(super) fn valid(&self, state: u64) -> bool {
        // SAFETY: pure predicate with the signature above, module still alive.
        unsafe { (self.holds)(state) != 0 }
    }
}

pub(super) const BLOCK: usize = 64;

fn block(
    b: &mut FunctionBuilder<'_>,
    plan: &Plan<'_>,
    parents: Value,
    n: Value,
    out: Value,
    ends: Value,
) -> Result<Value, String> {
    let body = b.create_block();
    let i = b.append_block_param(body, I64);
    let dst = b.append_block_param(body, I64);
    let done = b.create_block();
    let zero = b.ins().iconst(I64, 0);
    b.ins().jump(body, &[BlockArg::Value(zero), BlockArg::Value(out)]);
    b.switch_to_block(body);
    let index = b.ins().ishl_imm_u(i, 3);
    let src = b.ins().iadd(parents, index);
    let parent = b.ins().load(I64, MemFlagsData::trusted(), src, 0);
    let after = successors(b, plan, parent, dst)?;
    let bytes = b.ins().isub(after, out);
    let count = b.ins().ushr_imm_u(bytes, 3);
    let offset = b.ins().iadd(ends, index);
    b.ins().store(MemFlagsData::trusted(), count, offset, 0);
    let next = b.ins().iadd_imm_s(i, 1);
    let more = b.ins().icmp(IntCC::UnsignedLessThan, next, n);
    b.ins().brif(more, body, &[BlockArg::Value(next), BlockArg::Value(after)], done, &[]);
    b.switch_to_block(done);
    Ok(count)
}

fn successors(
    b: &mut FunctionBuilder<'_>,
    plan: &Plan<'_>,
    s: Value,
    base: Value,
) -> Result<Value, String> {
    // Data-dependent set membership produces unpredictable branches.
    // Every admitted write is total, even for a disabled action.
    let predicate = plan
        .program()
        .layout
        .fields
        .iter()
        .all(|f| matches!(f.ty, crate::packed::layout::PackedTy::BitSet { .. }));
    let mut dst = base;
    for a in &plan.program().actions {
        let mut enabled = b.ins().iconst(I64, 1);
        for pre in &a.pre {
            let PreStep::Guard(g) = pre else { return Err("unexpected binding".into()) };
            let test = expr(b, s, g)?;
            enabled = b.ins().band(enabled, test);
        }
        let branch = (!predicate).then(|| {
            let take = b.create_block();
            let join = b.create_block();
            let next = b.append_block_param(join, I64);
            b.ins().brif(enabled, take, &[], join, &[BlockArg::Value(dst)]);
            b.switch_to_block(take);
            (join, next)
        });
        let mut child = s;
        for w in &a.writes {
            let FieldWrite::Scalar { bit_offset, kind, value, .. } = w else {
                return Err("dynamic write".into());
            };
            let keep = !(((1u64 << kind.bits()) - 1) << bit_offset);
            let mask = b.ins().iconst(I64, keep as i64);
            let rest = b.ins().band(child, mask);
            // Simultaneous assignment: read every right-hand side from the parent.
            let v = expr(b, s, value)?;
            let bits = b.ins().ishl_imm_u(v, i64::from(*bit_offset));
            child = b.ins().bor(rest, bits);
        }
        b.ins().store(MemFlagsData::trusted(), child, dst, 0);
        if let Some((join, next)) = branch {
            let after = b.ins().iadd_imm_s(dst, 8);
            b.ins().jump(join, &[BlockArg::Value(after)]);
            b.switch_to_block(join);
            dst = next;
        } else {
            // Before action i at most i slots have been consumed, so even
            // a disabled last store is in bounds. Only advance on a hit.
            let advance = b.ins().ishl_imm_u(enabled, 3);
            dst = b.ins().iadd(dst, advance);
        }
    }
    Ok(dst)
}

fn expr(b: &mut FunctionBuilder<'_>, s: Value, e: &PExpr) -> Result<Value, String> {
    Ok(match e {
        PExpr::Int(v) => b.ins().iconst(I64, *v),
        PExpr::Bits(v) => b.ins().iconst(I64, *v as i64),
        PExpr::Bool(v) => b.ins().iconst(I64, i64::from(*v)),
        PExpr::Read { bit_offset, kind, .. } => {
            let v = b.ins().ushr_imm_u(s, i64::from(*bit_offset));
            let m = b.ins().iconst(I64, ((1u64 << kind.bits()) - 1) as i64);
            b.ins().band(v, m)
        }
        PExpr::BitIn { idx, set, .. } => {
            let PExpr::Int(i) = **idx else { return Err("dynamic index".into()) };
            let set = expr(b, s, set)?;
            let v = b.ins().ushr_imm_u(set, i);
            let one = b.ins().iconst(I64, 1);
            b.ins().band(v, one)
        }
        PExpr::BitLen(v) => {
            let bits = expr(b, s, v)?;
            b.ins().popcnt(bits)
        }
        PExpr::Not(v) => {
            let v = expr(b, s, v)?;
            let one = b.ins().iconst(I64, 1);
            b.ins().bxor(v, one)
        }
        PExpr::Bin { op, lhs, rhs } => {
            let a = expr(b, s, lhs)?;
            let c = expr(b, s, rhs)?;
            match op {
                PBinOp::And | PBinOp::BitAnd => b.ins().band(a, c),
                PBinOp::Or | PBinOp::BitOr => b.ins().bor(a, c),
                PBinOp::BitDiff => b.ins().band_not(a, c),
                _ => {
                    let cc = match op {
                        PBinOp::Eq => IntCC::Equal,
                        PBinOp::Ne => IntCC::NotEqual,
                        PBinOp::Le => IntCC::SignedLessThanOrEqual,
                        PBinOp::Lt => IntCC::SignedLessThan,
                        PBinOp::Ge => IntCC::SignedGreaterThanOrEqual,
                        PBinOp::Gt => IntCC::SignedGreaterThan,
                        _ => return Err("unsupported operator".into()),
                    };
                    let test = b.ins().icmp(cc, a, c);
                    b.ins().uextend(I64, test)
                }
            }
        }
        _ => return Err("unsupported expression".into()),
    })
}
