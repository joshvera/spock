//! A report as people read it: values as spock writes them, and each state of a trace as the
//! updates that reached it.

use std::{fmt::Write as _, time::Duration};

use spock_engine::{Outcome, Report, State, Value, trace::Select};
use spock_ir::{Program, Type, TypeDefKind};

use crate::style::{ACTION, COUNT, HEADING, MUTED, Palette, SUCCESS};

/// `value` as a spock literal.
pub fn value(program: &Program, value: &Value) -> String {
    value.show(program)
}

/// The changes that take `before` to `after`, as `path = value`, which a trace reads back. A
/// struct or a map with the same keys changes part by part; anything else is replaced.
fn diff(
    program: &Program,
    path: String,
    before: &Value,
    after: &Value,
    out: &mut Vec<String>,
    palette: &Palette,
) {
    if before == after {
        return;
    }
    match (before, after) {
        (Value::Struct(a, xs), Value::Struct(b, ys)) if a == b => {
            if let TypeDefKind::Struct(fields) = &program.def(*a).kind {
                for ((f, x), y) in fields.iter().zip(xs).zip(ys) {
                    diff(program, format!("{path}.{}", f.name), x, y, out, palette);
                }
                return;
            }
        }
        (Value::Map(xs), Value::Map(ys))
            if xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| x.0 == y.0) =>
        {
            for ((k, x), (_, y)) in xs.iter().zip(ys) {
                diff(program, format!("{path}[{}]", value(program, k)), x, y, out, palette);
            }
            return;
        }
        (Value::Seq(xs), Value::Seq(ys)) if xs.len() == ys.len() => {
            for (i, (x, y)) in xs.iter().zip(ys).enumerate() {
                diff(program, format!("{path}[{i}]"), x, y, out, palette);
            }
            return;
        }
        _ => {}
    }
    out.push(palette.assignment(&path, value(program, after)));
}

/// A counterexample to induction (RFD0009): an arbitrary pre-state satisfying the inductive
/// invariant (NOT labeled `State::init`), followed optionally by the step and its diff-only
/// changes to the post-state.
pub fn cti(program: &Program, pre: &State, post: Option<&State>) -> String {
    cti_in_color(program, pre, post, false)
}

pub(crate) fn cti_in_color(
    program: &Program,
    pre: &State,
    post: Option<&State>,
    color: bool,
) -> String {
    let palette = Palette(color);
    let fields = program.state_fields();
    let mut out = String::new();
    let _ = writeln!(out, "  {}", palette.paint(HEADING, "pre-state:"));
    for (f, v) in fields.iter().zip(&pre.fields) {
        let _ = writeln!(out, "    {}", palette.assignment(&f.name, value(program, v)));
    }
    if let Some(post) = post {
        let header = match post.action {
            Some(id) => call(program, &program.actions[id.index()].name, &post.args),
            None => "next".to_owned(),
        };
        let _ = writeln!(out, "  step: {}", palette.paint(ACTION, header));
        let mut updates = Vec::new();
        for (j, (f, v)) in fields.iter().zip(&post.fields).enumerate() {
            match pre.fields.get(j) {
                Some(before) => diff(program, f.name.clone(), before, v, &mut updates, &palette),
                None => updates.push(palette.assignment(&f.name, value(program, v))),
            }
        }
        if updates.is_empty() {
            updates.push(palette.paint(MUTED, "(no change)"));
        }
        for update in updates {
            let _ = writeln!(out, "    {update}");
        }
    }
    out
}

/// A trace, numbered, each state after the first as the updates that reached it, under the
/// action that took them when the engine knows it.
pub fn trace(program: &Program, trace: &[State]) -> String {
    noted(program, trace, |_| None)
}

/// A trace as [`trace`] prints it, with `note(i)` as a comment on the first line of the
/// state `i`, if it has one: `  2  State::read(a)  // line 4`.
pub fn noted(program: &Program, trace: &[State], note: impl Fn(usize) -> Option<String>) -> String {
    noted_in_color(program, trace, note, false)
}

pub(crate) fn trace_in_color(program: &Program, trace: &[State], color: bool) -> String {
    noted_in_color(program, trace, |_| None, color)
}

pub(crate) fn noted_in_color(
    program: &Program,
    trace: &[State],
    note: impl Fn(usize) -> Option<String>,
    color: bool,
) -> String {
    let palette = Palette(color);
    let fields = program.state_fields();
    let mut out = String::new();
    let width = trace.len().to_string().len();
    let blank = " ".repeat(width);
    for (i, state) in trace.iter().enumerate() {
        let action = match state.action {
            Some(id) => Some(call(program, &program.actions[id.index()].name, &state.args)),
            None if i == 0 => Some(program.actions[program.model.init.index()].name.clone()),
            None => None,
        };
        let mut updates = Vec::new();
        for (j, (f, v)) in fields.iter().zip(&state.fields).enumerate() {
            match i.checked_sub(1).and_then(|before| trace[before].fields.get(j)) {
                Some(before) => diff(program, f.name.clone(), before, v, &mut updates, &palette),
                None => updates.push(palette.assignment(&f.name, value(program, v))),
            }
        }
        if updates.is_empty() {
            updates.push(palette.paint(MUTED, "(no change)"));
        }
        let number = palette.paint(MUTED, format!("{:>width$}", i + 1));
        let note =
            note(i).map_or(String::new(), |note| palette.paint(MUTED, format!("  // {note}")));
        let mut updates = updates.into_iter();
        match action {
            Some(action) => {
                let _ = writeln!(out, "  {number}  {}{note}", palette.paint(ACTION, action));
            }
            None => {
                let _ = writeln!(out, "  {number}    {}{note}", updates.next().unwrap_or_default());
            }
        }
        for update in updates {
            let _ = writeln!(out, "  {blank}    {update}");
        }
    }
    out
}

/// The last line of a behavior that loops: `  back to 2: State::execute(n3)`, with `to`
/// counted from 0 and shown from 1, as the trace's states are.
pub fn back(program: &Program, to: usize, step: &State) -> String {
    back_in_color(program, to, step, false)
}

pub(crate) fn back_in_color(program: &Program, to: usize, step: &State, color: bool) -> String {
    let palette = Palette(color);
    let action = match step.action {
        Some(id) => call(program, &program.actions[id.index()].name, &step.args),
        None => "a step".to_owned(),
    };
    format!(
        "  {} {}\n",
        palette.paint(MUTED, format!("back to {}:", to + 1)),
        palette.paint(ACTION, action)
    )
}

/// An action with its arguments after `self`: `State::read(a)`, or `State::next` without any.
pub fn call(program: &Program, name: &str, args: &[Value]) -> String {
    if args.is_empty() {
        return name.to_owned();
    }
    let args: Vec<String> = args.iter().map(|a| value(program, a)).collect();
    format!("{name}({})", args.join(", "))
}

/// A path into a state, as a trace writes it: `pc[a]`, `log[2].term`, `last.1`.
pub fn path(program: &Program, path: &[Select]) -> String {
    let mut out = String::new();
    let mut ty = None;
    for (i, select) in path.iter().enumerate() {
        match (select, ty.map(|ty| program.ty(ty))) {
            // A path into the derived fields (F0012) goes on in the state's observed type.
            (Select::Observed, _) => {
                let state = program.tys.iter().position(|t| *t == Type::Def(program.state));
                ty = program
                    .derived
                    .as_ref()
                    .zip(state)
                    .and_then(|(d, state)| d.observed(spock_ir::Ty(state as u32)));
            }
            (Select::Field(f), None) if i == 0 => {
                let field = &program.state_fields()[*f as usize];
                out.push_str(&field.name);
                ty = Some(field.ty);
            }
            (Select::Field(f), Some(Type::Def(id))) => match &program.def(*id).kind {
                TypeDefKind::Struct(fields) => {
                    let dot = if out.is_empty() { "" } else { "." };
                    let _ = write!(out, "{dot}{}", fields[*f as usize].name);
                    ty = Some(fields[*f as usize].ty);
                }
                _ => {
                    let _ = write!(out, ".{f}");
                    ty = None;
                }
            },
            (Select::Field(f), Some(Type::Tuple(items))) => {
                let _ = write!(out, ".{f}");
                ty = items.get(*f as usize).copied();
            }
            (Select::Key(key), Some(Type::Map(_, v))) => {
                let _ = write!(out, "[{}]", value(program, key));
                ty = Some(*v);
            }
            (Select::Item(n), Some(Type::Seq(item))) => {
                let _ = write!(out, "[{n}]");
                ty = Some(*item);
            }
            // A path the types don't explain: written as it is, without names.
            (Select::Field(f), _) => {
                let _ = write!(out, ".{f}");
                ty = None;
            }
            (Select::Key(key), _) => {
                let _ = write!(out, "[{}]", value(program, key));
                ty = None;
            }
            (Select::Item(n), _) => {
                let _ = write!(out, "[{n}]");
                ty = None;
            }
        }
    }
    out
}

/// `n` with its thousands separated: 1,146.
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn seconds(elapsed: Duration) -> String {
    format!("{:.2} s", elapsed.as_secs_f64())
}

/// How much a check explored: `288 distinct states, depth 11 (1,146 generated in 0.01 s)`.
pub fn summary(report: &Report) -> String {
    summary_in_color(report, false)
}

pub(crate) fn summary_in_color(report: &Report, color: bool) -> String {
    let palette = Palette(color);
    let ok = if report.outcome == Outcome::Ok {
        format!("{}, ", palette.paint(SUCCESS, "ok"))
    } else {
        String::new()
    };
    format!(
        "{ok}{} distinct states, depth {} ({} generated in {})",
        palette.paint(COUNT, count(report.distinct)),
        palette.paint(COUNT, report.depth),
        palette.paint(COUNT, count(report.generated)),
        palette.paint(MUTED, seconds(report.elapsed))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_have_thousands_separators() {
        assert_eq!(count(7), "7");
        assert_eq!(count(1146), "1,146");
        assert_eq!(count(16959159), "16,959,159");
        assert_eq!(count(100000), "100,000");
    }
}
