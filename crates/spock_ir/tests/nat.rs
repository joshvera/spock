use spock_ir::{
    Action, ActionId, Builtin, Const, Expr, ExprKind, Local, LocalId, Model, Program, Span, Step,
    Type, TypeDef, TypeDefKind, TypeId,
};

fn program() -> Program {
    let mut p = Program::default();
    let span = Span::default();
    let state_id = TypeId(0);
    p.types.push(TypeDef { name: "State".into(), kind: TypeDefKind::Struct(vec![]), span });
    let state = p.intern(Type::Def(state_id));
    let int = p.intern(Type::Int);
    let nat = p.intern(Type::Nat);
    p.consts.push(Const {
        name: "N".into(),
        ty: nat,
        locals: vec![],
        span,
        value: Some(Expr {
            ty: nat,
            span,
            kind: ExprKind::Builtin(
                Builtin::ToNat,
                vec![Expr { ty: int, kind: ExprKind::Int(1), span }],
            ),
        }),
    });
    p.actions = vec![
        Action {
            name: "init".into(),
            params: 0,
            locals: vec![],
            body: Step::Yield(Expr { ty: state, kind: ExprKind::Struct(state_id, vec![]), span }),
            span,
        },
        Action {
            name: "next".into(),
            params: 1,
            locals: vec![Local { name: "self".into(), ty: state, span }],
            body: Step::Yield(Expr { ty: state, kind: ExprKind::Local(LocalId(0)), span }),
            span,
        },
    ];
    p.model = Model { init: ActionId(0), next: ActionId(1), ..Model::default() };
    p
}

#[test]
fn nat_is_distinct_unbounded_and_not_a_finite_enumeration() {
    let mut p = Program::default();
    let int = p.intern(Type::Int);
    let nat = p.intern(Type::Nat);
    assert_ne!(int, nat);
    assert_eq!(p.show(nat), "Nat");
    assert!(!p.finite(nat));
    assert!(p.uses_nat());
    for t in [Type::Set(nat), Type::Tuple(vec![nat]), Type::Map(nat, int), Type::Map(int, nat)] {
        let t = p.intern(t);
        assert!(!p.finite(t), "{}", p.show(t));
    }
}

#[test]
fn to_nat_has_one_integer_input_and_a_natural_result() {
    let p = program();
    assert!(p.validate().is_ok());
    let original = p.consts[0].value.as_ref().unwrap();
    let ExprKind::Builtin(Builtin::ToNat, args) = &original.kind else { panic!("{original:?}") };
    let input = args[0].clone();
    let mut invalid = vec![
        ExprKind::Builtin(Builtin::ToNat, vec![]),
        ExprKind::Builtin(Builtin::ToNat, vec![input.clone(), input.clone()]),
    ];
    let mut bool_p = p.clone();
    let boolean = bool_p.intern(Type::Bool);
    invalid.push(ExprKind::Builtin(
        Builtin::ToNat,
        vec![Expr { ty: boolean, kind: ExprKind::Bool(true), ..input.clone() }],
    ));
    for kind in invalid {
        let mut bad = bool_p.clone();
        bad.consts[0].value.as_mut().unwrap().kind = kind;
        let error = bad.validate().unwrap_err();
        assert!(error.message.contains("ToNat takes one Int and gives a Nat"), "{error:?}");
    }
    let mut bad = p.clone();
    bad.consts[0].value.as_mut().unwrap().ty = input.ty;
    let error = bad.validate().unwrap_err();
    assert!(error.message.contains("ToNat takes one Int and gives a Nat"), "{error:?}");
}
