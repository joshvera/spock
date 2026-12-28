//! Stream an injective Init projection followed by the identity relation.
//! The ordinary compiler still executes all choices and checks. Only
//! duplicate detection, storage and the second, all-stutter pass disappear.
use crate::{
    Outcome,
    code::Fields,
    memory::OUT_OF_MEMORY,
    packed_cpu::Request,
    rt::Error,
    search::{Search, violated},
    vm::Vm,
};
use spock_ir::{Domain, ExprKind, LocalId, Program, Step, Type, TypeDefKind};

fn plain(p: &Program, ty: spock_ir::Ty) -> bool {
    match p.ty(ty) {
        Type::Bool | Type::Int | Type::Range { .. } | Type::Nat | Type::String => true,
        Type::Def(id) => match &p.def(*id).kind {
            TypeDefKind::Atoms(_) => true,
            TypeDefKind::Variant(c) => c.iter().all(|v| v.fields.is_empty()),
            _ => false,
        },
        _ => false,
    }
}

// Every choice is a set or finite type (no duplicates), and every binder
// appears verbatim in its own state slot. Differences survive even when
// later domains depend on earlier choices. The thresholds are cost guards.
fn injective(p: &Program) -> bool {
    let init = &p.actions[p.model.init.index()];
    let next = &p.actions[p.model.next.index()];
    if init.params != 0
        || next.params != 1
        || !matches!(&next.body,Step::Yield(x) if matches!(x.kind,ExprKind::Local(LocalId(0))))
    {
        return false;
    }
    let mut step = &init.body;
    let mut bound = vec![];
    while let Step::OneOf { local, domain, then } = step {
        if bound.len() == 64 || bound.contains(local) {
            return false;
        }
        match domain {
            Domain::Type(_) => {}
            Domain::Set(expr) if matches!(p.ty(expr.ty), Type::Set(_)) => {}
            _ => return false,
        }
        bound.push(*local);
        step = then;
    }
    // A trailing require can only drop combinations.
    while let Step::If { then, otherwise, .. } = step {
        if !matches!(**otherwise, Step::Stop) {
            return false;
        }
        step = then;
    }
    let Step::Yield(out) = step else {
        return false;
    };
    let ExprKind::Struct(id, fields) = &out.kind else {
        return false;
    };
    if *id != p.state || bound.len() < 3 || bound.len() != fields.len() {
        return false;
    }
    for field in fields {
        let ExprKind::Local(local) = field.kind else {
            return false;
        };
        let Some(pos) = bound.iter().position(|x| *x == local) else {
            return false;
        };
        bound.swap_remove(pos);
        if !plain(p, field.ty) && !matches!(p.ty(field.ty),Type::Set(elem) if plain(p,*elem)) {
            return false;
        }
    }
    true
}

impl Search<'_, '_> {
    pub(crate) fn product(&mut self, req: &mut Request) -> Option<(Outcome, u32)> {
        let shared = self.shared;
        let c = shared.compiled;
        if !req.automatic()
            || c.keyed()
            || shared.record
            || !c.constraints.is_empty()
            || !c.step_constraints.is_empty()
            || !c.step_properties.is_empty()
            || c.terminal.is_some()
            || !c.por_candidates.is_empty()
            || !c.code.wants_native
            || !injective(shared.program)
        {
            return None;
        }
        let memory = || {
            Some((
                Outcome::Error {
                    message: OUT_OF_MEMORY.into(),
                    span: None,
                    trace: vec![],
                    kind: crate::rt::ErrorKind::Internal,
                },
                0,
            ))
        };
        if !shared.check_memory(0) {
            return memory();
        }
        let start = std::time::Instant::now();
        let mut compile = std::time::Duration::ZERO;
        // Defer the native compiler for small products. Like normal Init
        // this is a pure enumeration, so the native pass may start over.
        // No counts from the probe have been published to Search.
        let mut initial = Vm::new(&c.code, c.vars);
        let mut checks = Vm::new(&c.code, c.vars);
        let count = loop {
            let mut count = 0u64;
            let mut promote = false;
            let r = initial.run(&mut self.heap, &c.init, &[], &mut |heap, state, emit| {
                if emit.overflow.is_some() || count >= u64::MAX / 2 {
                    return Ok(false);
                }
                if count.is_multiple_of(256) && !shared.check_memory(0) {
                    return Err(Error::new(OUT_OF_MEMORY));
                }
                if count == 4096 && c.code.native.get().is_none() {
                    promote = true;
                    return Ok(false);
                }
                if violated(&mut checks, heap, c, state, None, Fields::ALL)?.is_some() {
                    return Ok(false);
                }
                count += 1;
                Ok(true)
            });
            if !shared.check_memory(0) || matches!(&r,Err(e) if e.message.contains(OUT_OF_MEMORY)) {
                return memory();
            }
            // Failures (including a bad initial value) need the ordinary
            // engine's exact first event, counts, diagnostics and trace.
            match r {
                Ok(true) if count != 0 => break count,
                Ok(false) if promote => {
                    let now = std::time::Instant::now();
                    if let Err(err) = c.code.promote_native(shared.store) {
                        if !shared.check_memory(0) || err.message.contains(OUT_OF_MEMORY) {
                            return memory();
                        }
                        return None;
                    }
                    compile = now.elapsed();
                    if !shared.check_memory(0) {
                        return memory();
                    }
                }
                _ => return None,
            }
        };
        self.distinct = usize::try_from(count).ok()?;
        self.generated = count * 2;
        self.distinct_by_depth.push(count);
        req.product(count, compile, start.elapsed());
        Some((Outcome::Ok, 1))
    }
}
