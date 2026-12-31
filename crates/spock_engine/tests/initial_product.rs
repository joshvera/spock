//! A large Cartesian product may promote init before exploring a single
//! state. It must still demand errors and choose the first witness in order.
use spock_engine::{Backend, Options, Outcome, Seed, check, check_on, seed};

#[test]
fn eager_initial_choices_preserve_error_order() {
    for reject_first in [true, false] {
        let source = format!(
            r#"
type A = 0..=15;
type B = A;
struct State {{ x: Int }}
impl State {{
    action init() -> State {{
        any a: A, b: B, c: A, d: B {{
            Self {{ x: 1 / (1 - d) + c + b + a }}
        }}
    }}
    action next(self) -> State {{ self }}
    fn ok(self) -> Bool {{ self.x != 1 || !{reject_first} }}
}}
model run {{
    init = State::init;
    next = State::next;
    invariants = [State::ok];
}}"#
        );
        let p = spock_types::load("init.spock", &source, None)
            .unwrap_or_else(|e| panic!("{}", e.render("init.spock", &source)));
        let reference = check_on(&p, &Options { workers: 1, ..Options::exact() }, Backend::Vm);
        if reject_first {
            assert!(matches!(reference.outcome, Outcome::InvariantViolated { .. }));
        } else {
            assert!(matches!(reference.outcome, Outcome::Error { .. }));
        }
        for workers in [1, 4] {
            let opts = Options { workers, ..Options::exact() };
            let Seed::Done(seeded) = seed(&p, &opts) else {
                panic!("seeding missed an initial violation or evaluation error");
            };
            assert_eq!(seeded.outcome, reference.outcome);
            assert_eq!(seeded.distinct, reference.distinct);
            assert_eq!(seeded.generated, reference.generated);
            assert_eq!(seeded.depth, reference.depth);
            let result = check(&p, &opts);
            assert_eq!(result.outcome, reference.outcome);
            assert_eq!(result.distinct, reference.distinct);
            assert_eq!(result.generated, reference.generated);
            assert_eq!(result.depth, reference.depth);
        }
    }
}
