//! RFD0003's parity rule: when spock's answer is TLC's.

use crate::answer::{Answer, Kind};

pub enum Verdict {
    Pass(String),
    /// The same answer, but spock didn't check some of what TLC did: properties the engine
    /// doesn't check yet, or that the port leaves out.
    Partial(String),
    Fail(String),
    /// Nothing to compare: TLC didn't answer, or answered about what the port leaves out.
    Skip(String),
}

impl Verdict {
    pub fn why(&self) -> &str {
        match self {
            Verdict::Pass(why)
            | Verdict::Partial(why)
            | Verdict::Fail(why)
            | Verdict::Skip(why) => why,
        }
    }
}

/// An answer, with the checker that gave it, which a verdict names.
#[derive(Clone, Copy)]
pub struct Named<'a> {
    pub checker: &'a str,
    pub answer: &'a Answer,
}

/// The answer spock is held to: TLC's, or everystate's where TLC gave none, as when TLC
/// failed or the pair runs no TLC.
pub fn reference<'a>(tlc: &'a Answer, everystate: Option<&'a Answer>) -> Named<'a> {
    match everystate {
        Some(everystate) if !tlc.answered() && everystate.answered() => {
            Named { checker: "everystate", answer: everystate }
        }
        _ => Named { checker: "TLC", answer: tlc },
    }
}

fn safety(kind: Kind) -> bool {
    matches!(kind, Kind::Invariant | Kind::StepProperty | Kind::Deadlock)
}

/// The evidence RFD0003 requires for this verdict. A pair of missing
/// measurements must never count as an equal depth or an equal trace.
pub(crate) fn missing_evidence(answer: &Answer) -> Option<&'static str> {
    match answer.kind {
        Kind::Ok if answer.distinct.is_none() || answer.depth.is_none() => {
            Some("missing distinct state count or depth")
        }
        kind if safety(kind) && matches!(answer.trace, None | Some(0)) => {
            Some("missing safety counterexample")
        }
        Kind::Error | Kind::NotRun => Some("no verdict"),
        _ => None,
    }
}

/// Whether `checked`'s answer is equivalent to `reference`'s, as spock's to TLC's:
/// - a complete run explores the same distinct states to the same depth;
/// - a run that stops at a safety problem finds one with a counterexample as short;
/// - a temporal violation is found by both, without comparing the lassos;
/// - a false assumption is found by both, without comparing which: TLC names one by its place.
///
/// Generated states aren't compared: that count depends on the order of exploration.
pub fn compare(checked: Named, reference: Named, unported: &[String]) -> Verdict {
    let (answer, expected) = (checked.answer, reference.answer);
    let (who, by) = (checked.checker, reference.checker);
    if !expected.answered() {
        return Verdict::Skip(format!("{by}: {}", expected.describe()));
    }
    if !answer.answered() {
        return Verdict::Fail(format!("{who}: {}", answer.describe()));
    }
    if !answer.unchecked.is_empty() && answer.kind == Kind::Ok && expected.kind == Kind::Temporal {
        return Verdict::Skip(format!(
            "{by} finds a temporal property violated, and {who} didn't check {}",
            answer.unchecked.join(", ")
        ));
    }
    if !unported.is_empty()
        && answer.kind == Kind::Ok
        && matches!(expected.kind, Kind::Temporal | Kind::StepProperty)
    {
        // A config names a property by an identifier. A checker may name what's violated
        // otherwise: TLC by its place, everystate by the definition the property expands to,
        // such as `Mapping!Spec` for `Refinement == Mapping!Spec`. Either may be unported.
        let unported_or_unnamed =
            expected.name.as_ref().is_none_or(|n| n.contains('!') || unported.contains(n));
        if unported_or_unnamed {
            return Verdict::Skip(format!(
                "{by} finds a violation, possibly of {}, which the port doesn't check",
                unported.join(", ")
            ));
        }
    }
    for (name, report) in [(who, answer), (by, expected)] {
        if let Some(reason) = missing_evidence(report) {
            return Verdict::Fail(format!("{name}: {reason}"));
        }
    }
    match (answer.kind, expected.kind) {
        (Kind::Ok, Kind::Ok) => {
            let missing: Vec<&str> =
                answer.unchecked.iter().chain(unported).map(String::as_str).collect();
            if answer.distinct == expected.distinct
                && answer.depth == expected.depth
                && missing.is_empty()
            {
                Verdict::Pass("the same distinct states and depth".to_owned())
            } else if answer.distinct == expected.distinct && answer.depth == expected.depth {
                Verdict::Partial(format!(
                    "the same distinct states and depth; {who} didn't check {}",
                    missing.join(", ")
                ))
            } else {
                Verdict::Fail(format!(
                    "distinct {} and depth {}, {by}'s {} and {}",
                    show(answer.distinct),
                    show(answer.depth),
                    show(expected.distinct),
                    show(expected.depth)
                ))
            }
        }
        (a, b) if safety(a) && safety(b) => {
            if answer.trace != expected.trace {
                Verdict::Fail(format!(
                    "a counterexample of {} states, {by}'s of {}",
                    show(answer.trace),
                    show(expected.trace)
                ))
            } else if a == b {
                Verdict::Pass(format!("the same problem, after {} states", show(expected.trace)))
            } else {
                Verdict::Pass(format!(
                    "a different problem at the same depth, after {} states",
                    show(expected.trace)
                ))
            }
        }
        (Kind::Temporal, Kind::Temporal) => {
            Verdict::Pass("both find a temporal property violated".to_owned())
        }
        (Kind::Assumption, Kind::Assumption) => {
            Verdict::Pass("both find an assumption false".to_owned())
        }
        _ => Verdict::Fail(format!("{who}: {}; {by}: {}", answer.describe(), expected.describe())),
    }
}

/// How two builds of spock answer differently, or nothing when they give one answer: the same
/// outcome and unchecked properties, the same distinct states and depth, and a counterexample
/// as long. The counts at a violation are compared too, since a report doesn't depend on the
/// number of workers (RFD0004). Generated states aren't: they count work, not an answer.
pub fn differences(new: &Answer, old: &Answer) -> Vec<String> {
    let mut differences = Vec::new();
    if (new.kind, &new.name) != (old.kind, &old.name) {
        differences.push("the outcome".to_owned());
    }
    if let Some(reason) = missing_evidence(new).or_else(|| missing_evidence(old)) {
        differences.push(reason.to_owned());
        return differences;
    }
    let counts = [
        ("distinct states", new.distinct, old.distinct),
        ("the depth", new.depth, old.depth),
        ("the counterexample's length", new.trace, old.trace),
    ];
    for (what, new, old) in counts {
        if new != old {
            differences.push(format!("{what}, {} against {}", show(new), show(old)));
        }
    }
    let gained: Vec<&str> =
        new.unchecked.iter().filter(|p| !old.unchecked.contains(p)).map(String::as_str).collect();
    let lost: Vec<&str> =
        old.unchecked.iter().filter(|p| !new.unchecked.contains(p)).map(String::as_str).collect();
    if !gained.is_empty() {
        differences.push(format!("it didn't check {}", gained.join(", ")));
    }
    if !lost.is_empty() {
        differences.push(format!("it checked {}", lost.join(", ")));
    }
    differences
}

fn show(n: Option<u64>) -> String {
    n.map_or_else(|| "?".to_owned(), |n| n.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spock's answer against TLC's.
    fn compare(spock: &Answer, tlc: &Answer, unported: &[String]) -> Verdict {
        let spock = Named { checker: "spock", answer: spock };
        super::compare(spock, Named { checker: "TLC", answer: tlc }, unported)
    }

    fn answer(kind: Kind, distinct: u64, depth: u64, trace: Option<u64>) -> Answer {
        Answer {
            kind,
            name: None,
            message: None,
            distinct: Some(distinct),
            generated: Some(0),
            depth: Some(depth),
            trace,
            unchecked: Vec::new(),
        }
    }

    #[test]
    fn matching_missing_evidence_never_counts_as_agreement() {
        let absent = Answer::not_run("no JSON report".into());
        let error = Answer { kind: Kind::Error, ..absent.clone() };
        for report in [absent, error] {
            assert!(!differences(&report, &report).is_empty());
        }
        let ok = answer(Kind::Ok, 12, 4, None);
        for report in [
            Answer { depth: None, ..ok.clone() },
            Answer { distinct: None, ..ok },
            answer(Kind::Invariant, 12, 4, None),
            answer(Kind::Deadlock, 12, 4, Some(0)),
        ] {
            assert!(matches!(compare(&report, &report, &[]), Verdict::Fail(_)));
            assert!(!differences(&report, &report).is_empty());
        }
    }

    #[test]
    fn complete_runs_compare_distinct_states_and_depth() {
        let tlc = answer(Kind::Ok, 288, 11, None);
        assert!(matches!(compare(&answer(Kind::Ok, 288, 11, None), &tlc, &[]), Verdict::Pass(_)));
        assert!(matches!(compare(&answer(Kind::Ok, 287, 11, None), &tlc, &[]), Verdict::Fail(_)));
    }

    #[test]
    fn violations_compare_counterexample_lengths() {
        let tlc = answer(Kind::Invariant, 14, 7, Some(7));
        // Counts at a violation depend on the order of exploration, so they aren't compared.
        assert!(matches!(
            compare(&answer(Kind::Invariant, 20, 7, Some(7)), &tlc, &[]),
            Verdict::Pass(_)
        ));
        assert!(matches!(
            compare(&answer(Kind::Deadlock, 20, 7, Some(7)), &tlc, &[]),
            Verdict::Pass(_)
        ));
        assert!(matches!(
            compare(&answer(Kind::Invariant, 20, 8, Some(8)), &tlc, &[]),
            Verdict::Fail(_)
        ));
        assert!(matches!(compare(&answer(Kind::Ok, 20, 8, None), &tlc, &[]), Verdict::Fail(_)));
    }

    #[test]
    fn false_assumptions_compare_by_kind() {
        let tlc = Answer {
            name: Some("Assumption line 5, col 8 to line 5, col 16 of module F is false.".into()),
            distinct: None,
            depth: None,
            ..answer(Kind::Assumption, 0, 0, None)
        };
        let spock = Answer { name: Some("even".into()), ..answer(Kind::Assumption, 0, 0, None) };
        assert!(matches!(compare(&spock, &tlc, &[]), Verdict::Pass(_)));
        assert!(matches!(compare(&answer(Kind::Ok, 0, 0, None), &tlc, &[]), Verdict::Fail(_)));
    }

    #[test]
    fn two_builds_agree_on_answers_and_on_counts_at_a_violation() {
        let ok = answer(Kind::Ok, 288, 11, None);
        assert!(differences(&ok, &answer(Kind::Ok, 288, 11, None)).is_empty());
        assert_eq!(
            differences(&ok, &answer(Kind::Ok, 289, 11, None)),
            ["distinct states, 288 against 289"]
        );
        let checked_less = Answer { unchecked: vec!["State::live".into()], ..ok.clone() };
        assert_eq!(differences(&checked_less, &ok), ["it didn't check State::live"]);
        assert_eq!(differences(&ok, &checked_less), ["it checked State::live"]);
        let violation = answer(Kind::Invariant, 14, 7, Some(7));
        let generated_more = Answer { generated: Some(99), ..violation.clone() };
        assert!(differences(&violation, &generated_more).is_empty());
        assert_eq!(
            differences(&violation, &answer(Kind::Invariant, 20, 7, Some(7))),
            ["distinct states, 14 against 20"]
        );
        assert_eq!(
            differences(&violation, &answer(Kind::Ok, 20, 7, None)),
            [
                "the outcome",
                "distinct states, 14 against 20",
                "the counterexample's length, 7 against ?"
            ]
        );
    }

    #[test]
    fn unported_properties_and_tlc_errors_skip() {
        let temporal = Answer { name: None, ..answer(Kind::Temporal, 302, 10, None) };
        assert!(matches!(
            compare(&answer(Kind::Ok, 302, 10, None), &temporal, &["TDSpec".into()]),
            Verdict::Skip(_)
        ));
        assert!(matches!(
            compare(&answer(Kind::Ok, 302, 10, None), &temporal, &[]),
            Verdict::Fail(_)
        ));
        // A refinement's step violated, which TLC names by its place in the refined spec.
        let refinement = answer(Kind::StepProperty, 12, 5, Some(5));
        assert!(matches!(
            compare(&answer(Kind::Ok, 13, 5, None), &refinement, &["Refinement".into()]),
            Verdict::Skip(_)
        ));
        // everystate names it by the definition the property expands to.
        let expanded = Answer { name: Some("Mapping!Spec".into()), ..refinement.clone() };
        assert!(matches!(
            compare(&answer(Kind::Ok, 13, 5, None), &expanded, &["Refinement".into()]),
            Verdict::Skip(_)
        ));
        let other = Answer { name: Some("NoSkip".into()), ..refinement.clone() };
        assert!(matches!(
            compare(&answer(Kind::Ok, 13, 5, None), &other, &["Refinement".into()]),
            Verdict::Fail(_)
        ));
        let unchecked =
            Answer { unchecked: vec!["State::liveness".into()], ..answer(Kind::Ok, 302, 10, None) };
        assert!(matches!(compare(&unchecked, &temporal, &[]), Verdict::Skip(_)));
        let ok = answer(Kind::Ok, 302, 10, None);
        assert!(
            matches!(compare(&unchecked, &ok, &[]), Verdict::Partial(why) if why.contains("State::liveness"))
        );
        let unported = compare(&ok, &ok, &["LSpec".into()]);
        assert!(matches!(unported, Verdict::Partial(why) if why.ends_with("didn't check LSpec")));
        let error = Answer::not_run("no java".into());
        assert!(matches!(compare(&answer(Kind::Ok, 1, 1, None), &error, &[]), Verdict::Skip(_)));
    }

    #[test]
    fn everystate_answers_where_tlc_gives_no_answer() {
        let ok = answer(Kind::Ok, 302, 10, None);
        let none = Answer::not_run("the pair runs no TLC".into());
        assert_eq!(reference(&ok, Some(&ok)).checker, "TLC");
        assert_eq!(reference(&none, Some(&ok)).checker, "everystate");
        assert_eq!(reference(&none, None).checker, "TLC");
        let failed = Answer { kind: Kind::Error, ..Answer::not_run("parse error".into()) };
        assert_eq!(reference(&none, Some(&failed)).checker, "TLC");
        // A verdict names the checkers it compares.
        let deeper = answer(Kind::Ok, 302, 11, None);
        let everystate = Named { checker: "everystate", answer: &deeper };
        let verdict = super::compare(everystate, Named { checker: "TLC", answer: &ok }, &[]);
        assert!(
            matches!(verdict, Verdict::Fail(why) if why == "distinct 302 and depth 11, TLC's 302 and 10")
        );
    }
}
