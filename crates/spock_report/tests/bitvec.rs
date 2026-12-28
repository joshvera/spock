use std::time::Duration;

use serde_json::json;
use spock_engine::{Outcome, Report, State, Value};
use spock_ir::{Field, Program, Type, TypeDef, TypeDefKind, TypeId};
use spock_report::{json::report, show::cti};

fn value(text: &str) -> Value {
    Value::BitVec(text.parse().unwrap())
}

#[test]
fn reports_keep_fixed_width_state_values_and_map_keys_exact() {
    let mut program = Program::default();
    let high = program.intern(Type::BitVec("u64".parse().unwrap()));
    let key = program.intern(Type::BitVec("i8".parse().unwrap()));
    let map = program.intern(Type::Map(key, high));
    program.state = TypeId(0);
    program.types.push(TypeDef {
        name: "State".into(),
        kind: TypeDefKind::Struct(vec![
            Field { name: "counts".into(), ty: map, span: Default::default() },
            Field { name: "low".into(), ty: key, span: Default::default() },
        ]),
        span: Default::default(),
    });
    let state = |count| State {
        action: None,
        args: vec![],
        fields: vec![Value::Map(vec![(value("-1i8"), value(count))]), value("-128i8")],
    };
    let pre = state("0u64");
    let post = state("18446744073709551615u64");
    let text = cti(&program, &pre, Some(&post));
    assert!(text.contains("low = -128i8"), "{text}");
    assert!(text.contains("counts[-1i8] = 18446744073709551615u64"), "{text}");

    let result = Report {
        distinct: 2,
        generated: 2,
        depth: 2,
        elapsed: Duration::ZERO,
        outcome: Outcome::InvariantViolated { name: "safe".into(), trace: vec![pre, post] },
        witnesses: vec![],
        unchecked: vec![],
        search: None,
        distinct_by_depth: vec![],
    };
    let json: serde_json::Value =
        serde_json::from_str(&report("bits.spock", &program, &result, None)).unwrap();
    assert_eq!(json["trace"][1]["state"]["low"], json!({"type":"i8", "value":"-128"}));
    assert_eq!(
        json["trace"][1]["state"]["counts"],
        json!([[{"type":"i8", "value":"-1"}, {"type":"u64", "value":"18446744073709551615"}]])
    );
}
