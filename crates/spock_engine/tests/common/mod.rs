//! Helpers for the engine's tests: checking with 1 and 4 workers, loading `.spock` sources
//! with the front end, and programs built by hand.
//!
//! `lost_update` is the front end's own example (`crates/spock_ir/tests/validate.rs`):
//!
//! ```spock
//! type Proc;
//! type Pc = | Read | Write | Done
//!
//! struct State { x: Int, pc: Map<Proc, Pc>, reg: Map<Proc, Int> }
//!
//! impl State {
//!     action init() -> State {
//!         State { x: 0, pc: { p -> Read for p: Proc }, reg: { p -> 0 for p: Proc } }
//!     }
//!     action read(self, p: Proc) -> State {
//!         require self.pc[p] == Read;
//!         Self { ..self, pc: self.pc.update(p, Write), reg: self.reg.update(p, self.x) }
//!     }
//!     action write(self, p: Proc) -> State {
//!         require self.pc[p] == Write;
//!         Self { ..self, x: self.reg[p] + 1, pc: self.pc.update(p, Done) }
//!     }
//!     action next(self) -> State {
//!         any p: Proc { any { self.read(p), self.write(p) } }
//!     }
//!     fn no_lost_update(self) -> Bool {
//!         all p: Proc { self.pc[p] == Done } ==> self.x == 2
//!     }
//! }
//!
//! model two_procs {
//!     type Proc = {a, b};
//!     init = State::init;
//!     next = State::next;
//!     invariants = [State::no_lost_update];
//! }
//! ```

#![allow(dead_code)]

use spock_engine::{Options, Report, check};

use spock_ir::*;

pub struct Builder {
    pub program: Program,
}

impl Builder {
    fn ty(&mut self, ty: Type) -> Ty {
        self.program.intern(ty)
    }

    fn expr(&mut self, ty: Type, kind: ExprKind) -> Expr {
        Expr { kind, ty: self.ty(ty), span: Span::default() }
    }

    fn local(&mut self, name: &str, ty: Type) -> Local {
        Local { name: name.into(), ty: self.ty(ty), span: Span::default() }
    }
}

pub const PROC: TypeId = TypeId(0);
pub const PC: TypeId = TypeId(1);
pub const STATE: TypeId = TypeId(2);
pub const READ: u32 = 0;
pub const WRITE: u32 = 1;
pub const DONE: u32 = 2;

pub fn lost_update() -> Program {
    let mut b = Builder { program: Program::default() };
    let proc = b.ty(Type::Def(PROC));
    let pc = b.ty(Type::Def(PC));
    let int = b.ty(Type::Int);
    let pcs = b.ty(Type::Map(proc, pc));
    let regs = b.ty(Type::Map(proc, int));
    let field = |name: &str, ty| Field { name: name.into(), ty, span: Span::default() };
    let ctor = |name: &str| Ctor { name: name.into(), fields: vec![], span: Span::default() };
    b.program.types = vec![
        TypeDef {
            name: "Proc".into(),
            kind: TypeDefKind::Atoms(vec!["a".into(), "b".into()]),
            span: Span::default(),
        },
        TypeDef {
            name: "Pc".into(),
            kind: TypeDefKind::Variant(vec![ctor("Read"), ctor("Write"), ctor("Done")]),
            span: Span::default(),
        },
        TypeDef {
            name: "State".into(),
            kind: TypeDefKind::Struct(vec![field("x", int), field("pc", pcs), field("reg", regs)]),
            span: Span::default(),
        },
    ];
    b.program.state = STATE;
    let state = Type::Def(STATE);
    let (x, pc_field, reg) = (0, 1, 2);

    let this = |b: &mut Builder| b.expr(state.clone(), ExprKind::Local(LocalId(0)));
    let p = |b: &mut Builder| b.expr(Type::Def(PROC), ExprKind::Local(LocalId(1)));
    let get = |b: &mut Builder, field: u32, ty: Type| {
        let s = this(b);
        b.expr(ty, ExprKind::Field(Box::new(s), field))
    };
    let pc_of_p = |b: &mut Builder| {
        let map = get(b, pc_field, Type::Map(proc, pc));
        let key = p(b);
        b.expr(Type::Def(PC), ExprKind::Index(Box::new(map), Box::new(key)))
    };
    let is = |b: &mut Builder, lhs: Expr, ctor: u32| {
        let rhs = b.expr(Type::Def(PC), ExprKind::Ctor(PC, ctor, vec![]));
        b.expr(Type::Bool, ExprKind::Binary(BinOp::Eq, Box::new(lhs), Box::new(rhs)))
    };
    let guarded = |cond: Expr, state: Expr| Step::If {
        cond,
        then: Box::new(Step::Yield(state)),
        otherwise: Box::new(Step::Stop),
    };

    // init
    let every_proc = |b: &mut Builder, value: Expr, ty: Type| {
        let domain = Domain::Type(b.ty(Type::Def(PROC)));
        b.expr(
            ty,
            ExprKind::MapOf { local: LocalId(0), domain: Box::new(domain), value: Box::new(value) },
        )
    };
    let zero = b.expr(Type::Int, ExprKind::Int(0));
    let read = b.expr(Type::Def(PC), ExprKind::Ctor(PC, READ, vec![]));
    let pcs0 = every_proc(&mut b, read, Type::Map(proc, pc));
    let zero2 = b.expr(Type::Int, ExprKind::Int(0));
    let regs0 = every_proc(&mut b, zero2, Type::Map(proc, int));
    let init_state = b.expr(state.clone(), ExprKind::Struct(STATE, vec![zero, pcs0, regs0]));
    let p_local = b.local("p", Type::Def(PROC));
    let self_local = b.local("self", state.clone());
    let s_local = b.local("s", state.clone());
    let init = Action {
        name: "init".into(),
        params: 0,
        locals: vec![p_local.clone()],
        body: Step::Yield(init_state),
        span: Span::default(),
    };

    // read and write
    let cur = pc_of_p(&mut b);
    let cond = is(&mut b, cur, READ);
    let base = this(&mut b);
    let key = p(&mut b);
    let write = b.expr(Type::Def(PC), ExprKind::Ctor(PC, WRITE, vec![]));
    let key2 = p(&mut b);
    let xv = get(&mut b, x, Type::Int);
    let read_state = b.expr(
        state.clone(),
        ExprKind::Update {
            base: Box::new(base),
            updates: vec![
                (vec![PathStep::Field(pc_field), PathStep::Index(key)], write),
                (vec![PathStep::Field(reg), PathStep::Index(key2)], xv),
            ],
        },
    );
    let read_action = Action {
        name: "read".into(),
        params: 2,
        locals: vec![self_local.clone(), p_local.clone()],
        body: guarded(cond, read_state),
        span: Span::default(),
    };
    let cur = pc_of_p(&mut b);
    let cond = is(&mut b, cur, WRITE);
    let base = this(&mut b);
    let regs = get(&mut b, reg, Type::Map(proc, int));
    let key = p(&mut b);
    let r = b.expr(Type::Int, ExprKind::Index(Box::new(regs), Box::new(key)));
    let one = b.expr(Type::Int, ExprKind::Int(1));
    let plus = b.expr(Type::Int, ExprKind::Binary(BinOp::Add, Box::new(r), Box::new(one)));
    let key = p(&mut b);
    let done = b.expr(Type::Def(PC), ExprKind::Ctor(PC, DONE, vec![]));
    let write_state = b.expr(
        state.clone(),
        ExprKind::Update {
            base: Box::new(base),
            updates: vec![
                (vec![PathStep::Field(x)], plus),
                (vec![PathStep::Field(pc_field), PathStep::Index(key)], done),
            ],
        },
    );
    let write_action = Action {
        name: "write".into(),
        params: 2,
        locals: vec![self_local.clone(), p_local.clone()],
        body: guarded(cond, write_state),
        span: Span::default(),
    };

    // next
    let call = |b: &mut Builder, action: u32| {
        let s = this(b);
        let p = p(b);
        let yielded = b.expr(state.clone(), ExprKind::Local(LocalId(2)));
        Step::Bind {
            local: LocalId(2),
            action: ActionId(action),
            args: vec![s, p],
            then: Box::new(Step::Yield(yielded)),
        }
    };
    let branches = vec![call(&mut b, 1), call(&mut b, 2)];
    let proc_ty = b.ty(Type::Def(PROC));
    let next = Action {
        name: "next".into(),
        params: 1,
        locals: vec![self_local.clone(), p_local.clone(), s_local],
        body: Step::OneOf {
            local: LocalId(1),
            domain: Domain::Type(proc_ty),
            then: Box::new(Step::Any(branches)),
        },
        span: Span::default(),
    };

    // no_lost_update
    let cur = pc_of_p(&mut b);
    let all_done_body = is(&mut b, cur, DONE);
    let all_done = b.expr(
        Type::Bool,
        ExprKind::Quant {
            exists: false,
            binders: vec![(LocalId(1), Domain::Type(proc_ty))],
            body: Box::new(all_done_body),
        },
    );
    let xv = get(&mut b, x, Type::Int);
    let two = b.expr(Type::Int, ExprKind::Int(2));
    let x_is_2 = b.expr(Type::Bool, ExprKind::Binary(BinOp::Eq, Box::new(xv), Box::new(two)));
    let body =
        b.expr(Type::Bool, ExprKind::Binary(BinOp::Implies, Box::new(all_done), Box::new(x_is_2)));
    let bool_ty = b.ty(Type::Bool);
    b.program.fns = vec![Function {
        name: "no_lost_update".into(),
        params: 1,
        locals: vec![self_local, p_local],
        ret: bool_ty,
        recursive: false,
        body,
        span: Span::default(),
    }];
    b.program.actions = vec![init, read_action, write_action, next];
    b.program.model = Model {
        name: "two_procs".into(),
        init: ActionId(0),
        next: ActionId(3),
        invariants: vec![FnId(0)],
        deadlock: true,
        ..Model::default()
    };
    b.program
}

/// Checks `program` with 1 and 4 workers, which must give the same report. A check that runs
/// away stops with an error instead of hanging the test.
pub fn check_both(program: &Program) -> Report {
    check_capped(program, 100_000)
}

/// [`check_both`], stopping after `max_distinct` states: specs whose states grow without
/// bound if a check doesn't fire need a small cap to fail fast.
pub fn check_capped(program: &Program, max_distinct: u64) -> Report {
    assert_eq!(program.validate(), Ok(()));
    check_unvalidated(program, max_distinct)
}

/// [`check_capped`] of a program `validate` may reject: for what the engine does with one.
pub fn check_unvalidated(program: &Program, max_distinct: u64) -> Report {
    let options = |workers| Options {
        workers,
        progress: false,
        max_distinct: Some(max_distinct),
        expected_distinct: None,
    };
    let one = check(program, &options(1));
    let four = check(program, &options(4));
    let summary = |r: &Report| (r.distinct, r.generated, r.depth, r.outcome.clone());
    assert_eq!(summary(&one), summary(&four), "1 and 4 workers disagree");
    one
}

/// The model `model` of the spec `source`, lowered by the front end.
#[allow(dead_code)]
pub fn load(source: &str, model: &str) -> Program {
    spock_types::load("test.spock", source, Some(model))
        .unwrap_or_else(|d| panic!("{}", d.render("test.spock", source)))
}
