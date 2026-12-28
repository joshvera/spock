//! Targeted Spock models and a type-directed random program generator.
//! Keep the generator last so the scheduler can give it extra weight.

use std::fmt::Write as _;

use super::Rng;

pub const NUM_ARCHETYPES: usize = 19;

pub fn synthesize_spec(archetype: usize, rng: &mut Rng) -> String {
    match archetype % NUM_ARCHETYPES {
        0 => synth_protocol_map_enum(rng),
        1 => synth_sets_ranges_nat(rng),
        2 => synth_seq_option_match(rng),
        3 => synth_bitvec_widths(rng),
        4 => synth_floats_ieee_fp8(rng),
        5 => synth_rationals(rng),
        6 => synth_unicode_text(rng),
        7 => synth_liveness_fairness_terminal(rng),
        8 => synth_branching(rng),
        9 => synth_past_history(rng),
        10 => synth_probabilistic_mdp(rng),
        11 => synth_nested_maps_hofs_enabled(rng),
        12 => synth_generics_traits(rng),
        13 => synth_coi_ghost_inductive(rng),
        14 => synth_actors(rng),
        15 => synth_edge_exprs(rng),
        16 => synth_try_op_sroa_por(rng),
        17 => synth_contracts(rng),
        _ => synth_type_directed_random(rng),
    }
}

/// A debit reaches zero in a bounded number of steps. Tighten one
/// boundary or pass zero to exercise failures, including before a guard.
fn synth_contracts(rng: &mut Rng) -> String {
    let amount = rng.range(1, 3);
    let initial = amount * rng.range(1, 5);
    let fault = rng.usize(6);
    let argument = if fault == 0 { 0 } else { amount };
    let funds = if fault == 1 { "n < b" } else { "n <= b" };
    let debit = if fault == 2 { "result > 0" } else { "result == b - n" };
    let payment =
        if fault == 3 { "result.balance > 0" } else { "result.balance == self.balance - n" };
    format!(
        r#"type Balance = Int where self >= 0;
fn debit(b: Balance, n: Int) -> Balance
    requires n > 0 && {funds}
    ensures {debit}
{{ b - n }}
struct S {{ balance: Balance }}
impl S {{
    action init() -> S {{ S {{ balance: {initial} }} }}
    action pay(self, n: Int) -> S
        requires n > 0
        ensures {payment}
    {{
        require n > 0 && self.balance >= n;
        S {{ balance: debit(self.balance, n) }}
    }}
    action next(self) -> S {{ self.pay({argument}) }}
}}
model m {{ init = S::init; next = S::next; deadlock = false; }}
"#
    )
}

/// Archetype 0: Multi-process atoms, tagged enums, Map<Proc, Phase>, Set<Proc>, symmetry,
/// step_properties, quantifiers, `one_of`, `require let`.
fn synth_protocol_map_enum(rng: &mut Rng) -> String {
    let n_procs = rng.range(2, 3);
    let max_val = rng.range(2, 4);
    let use_sym = rng.chance(55);
    let deadlock = rng.chance(35);
    let add_dead_field = rng.chance(60);
    let add_step_prop = rng.chance(55);
    let inject_bug = rng.chance(25);
    let inv_bound = if inject_bug { max_val - 1 } else { max_val };
    let procs: Vec<String> = (1..=n_procs).map(|i| format!("p{i}")).collect();

    let mut s = String::new();
    let _ = writeln!(s, "type Proc;");
    let _ = writeln!(s, "const MAX: Int;");
    let _ = writeln!(s, "type Phase = | Idle | Ready(0..=MAX) | Active | Done");
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    phase: Map<Proc, Phase>,");
    let _ = writeln!(s, "    done_set: Set<Proc>,");
    let _ = writeln!(s, "    round: 0..=MAX,");
    if add_dead_field {
        let _ = writeln!(s, "    audit_ticks: 0..=MAX,");
    }
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(s, "        State {{");
    let _ = writeln!(s, "            phase: {{ p -> Idle for p: Proc }},");
    let _ = writeln!(s, "            done_set: {{}},");
    let _ = writeln!(s, "            round: 0,");
    if add_dead_field {
        let _ = writeln!(s, "            audit_ticks: 0,");
    }
    let _ = writeln!(s, "        }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action prepare(self, p: Proc) -> State {{");
    let _ = writeln!(s, "        require self.phase[p] == Idle;");
    let _ = writeln!(s, "        let r = one_of(0..=self.round);");
    let _ = writeln!(s, "        Self {{ ..self, phase: self.phase.update(p, Ready(r)) }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action enter(self, p: Proc) -> State {{");
    let _ = writeln!(s, "        require let Ready(r) = self.phase[p];");
    if !inject_bug {
        let _ = writeln!(s, "        require !exists q: Proc {{ self.phase[q] == Active }};");
    }
    let _ = writeln!(s, "        require r <= self.round;");
    let _ = writeln!(s, "        Self {{ ..self, phase: self.phase.update(p, Active) }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action finish(self, p: Proc) -> State {{");
    let _ = writeln!(s, "        require self.phase[p] == Active;");
    let _ = writeln!(
        s,
        "        let next_round = if self.round < MAX {{ self.round + 1 }} else {{ self.round }};"
    );
    if add_dead_field {
        let _ = writeln!(
            s,
            "        let ticks = if self.audit_ticks < MAX {{ self.audit_ticks + 1 }} else {{ 0 }};"
        );
        let _ = writeln!(
            s,
            "        Self {{ ..self, phase: self.phase.update(p, Done), done_set: self.done_set | {{p}}, round: next_round, audit_ticks: ticks }}"
        );
    } else {
        let _ = writeln!(
            s,
            "        Self {{ ..self, phase: self.phase.update(p, Done), done_set: self.done_set | {{p}}, round: next_round }}"
        );
    }
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action reset(self, p: Proc) -> State {{");
    let _ = writeln!(s, "        require self.phase[p] == Done;");
    let _ = writeln!(
        s,
        "        Self {{ ..self, phase: self.phase.update(p, Idle), done_set: self.done_set - {{p}} }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(
        s,
        "        any p: Proc {{ self.prepare(p), self.enter(p), self.finish(p), self.reset(p) }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn mutex(self) -> Bool {{");
    let _ = writeln!(
        s,
        "        all a: Proc {{ all b: Proc {{ (self.phase[a] == Active && self.phase[b] == Active) ==> a == b }} }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn done_consistent(self) -> Bool {{");
    let _ = writeln!(
        s,
        "        self.round <= {inv_bound} && all p: Proc {{ (p in self.done_set) == (self.phase[p] == Done) }}"
    );
    let _ = writeln!(s, "    }}");

    if add_step_prop {
        let _ = writeln!(s, "    fn round_monotone(self, next: State) -> Bool {{");
        let _ = writeln!(s, "        self.round <= next.round");
        let _ = writeln!(s, "    }}");
    }

    let _ = writeln!(s, "}}");
    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    type Proc = {{{}}};", procs.join(", "));
    let _ = writeln!(s, "    const MAX = {max_val};");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::mutex, State::done_consistent];");
    if add_step_prop {
        let _ = writeln!(s, "    step_properties = [State::round_monotone];");
    }
    if use_sym {
        let _ = writeln!(s, "    symmetry = [Proc];");
    }
    let _ = writeln!(s, "    deadlock = {deadlock};");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 1: Sets (`|`, `&`, `-`, `<=`, `.subsets()`, `.flatten()`, `.min()`, `.max()`),
/// comprehensions, `choose`, `Nat`, `.to_nat()`, signed `/` and `%`.
fn synth_sets_ranges_nat(rng: &mut Rng) -> String {
    let n = rng.range(3, 4);
    let limit = rng.range(2, 4);
    let deadlock = rng.chance(35);
    let violate_range = rng.chance(20);
    let cap_hi = if violate_range { n + 1 } else { n };

    let mut s = String::new();
    let _ = writeln!(s, "const N: Nat;");
    let _ = writeln!(s, "type Elem = 0..N;");
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    bag: Set<Elem>,");
    let _ = writeln!(s, "    picked: Set<Elem>,");
    let _ = writeln!(s, "    score: 0..={n},");
    let _ = writeln!(s, "    count: Nat,");
    let _ = writeln!(s, "    rem_acc: Int,");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "fn sum_bounds(s: Set<Elem>) -> Int {{");
    let _ = writeln!(s, "    if s.is_empty() {{ 0 }} else {{ s.min() + s.max() }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ =
        writeln!(s, "        State {{ bag: 0..N, picked: {{}}, score: 0, count: 0, rem_acc: 0 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action take_elem(self) -> State {{");
    let _ = writeln!(s, "        require !self.bag.is_empty();");
    let _ = writeln!(s, "        require self.count < {limit};");
    let _ = writeln!(s, "        let x = choose e in self.bag {{ e >= 0 }};");
    let _ = writeln!(
        s,
        "        let next_score = if self.score < {cap_hi} {{ self.score + 1 }} else {{ self.score }};"
    );
    let _ = writeln!(s, "        let neg_rem = (-(x + 3)) % 3 + (-(x + 5)) / 2;");
    let _ = writeln!(s, "        let next_cnt = (self.count - 0 + 1).to_nat();");
    let _ = writeln!(
        s,
        "        Self {{ ..self, bag: self.bag - {{x}}, picked: self.picked | {{x}}, score: next_score, count: next_cnt, rem_acc: neg_rem }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action swap_even(self) -> State {{");
    let _ = writeln!(s, "        let evens = {{ x for x in self.picked if x % 2 == 0 }};");
    let _ = writeln!(s, "        require evens.len() > 0;");
    let _ = writeln!(s, "        let x = one_of(evens);");
    let _ = writeln!(
        s,
        "        Self {{ ..self, bag: self.bag | {{x}}, picked: self.picked - {{x}} }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(s, "        any {{ self.take_elem(), self.swap_even() }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn partition_ok(self) -> Bool {{");
    let _ = writeln!(
        s,
        "        (self.bag & self.picked) == {{}} && (self.bag | self.picked) == (0..N) && self.picked <= (0..N)"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn bounds_ok(self) -> Bool {{");
    let _ = writeln!(
        s,
        "        let ps = self.picked.subsets(); ps.flatten() == self.picked && sum_bounds(self.picked) <= 2 * N && self.count <= {limit}"
    );
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    const N = {n};");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::partition_ok, State::bounds_ok];");
    let _ = writeln!(s, "    deadlock = {deadlock};");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 2: Sequences (`push`, `head`, `tail`, `slice`, `++`, `.elements()`, `.update`),
/// `Option<T>`, tuples, `match` with or-patterns (`A | B`), struct/tuple destructuring.
fn synth_seq_option_match(rng: &mut Rng) -> String {
    let cap = rng.range(2, 4);
    let max_item = rng.range(2, 3);
    let deadlock = rng.chance(30);
    let inv_bug = rng.chance(25);
    let check_cap = if inv_bug { cap - 1 } else { cap };

    let mut s = String::new();
    let _ = writeln!(s, "type Msg = | Ping(0..={max_item}) | Pong((0..={max_item}, Bool)) | Nop");
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    q: Seq<Msg>,");
    let _ = writeln!(s, "    last: Option<Int>,");
    let _ = writeln!(s, "    acked: 0..={cap},");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "fn msg_val(m: Msg) -> Int {{");
    let _ = writeln!(s, "    match m {{");
    let _ = writeln!(s, "        Ping(0) | Nop => 0,");
    let _ = writeln!(s, "        Ping(v) => v,");
    let _ = writeln!(s, "        Pong((v, ok)) => if ok {{ v }} else {{ 0 }},");
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(s, "        State {{ q: [], last: None, acked: 0 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action enq_ping(self, v: 0..={max_item}) -> State {{");
    let _ = writeln!(s, "        require self.q.len() < {cap};");
    let _ = writeln!(s, "        Self {{ ..self, q: self.q ++ [Ping(v)] }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action enq_pong(self, v: 0..={max_item}) -> State {{");
    let _ = writeln!(s, "        require self.q.len() < {cap};");
    let _ = writeln!(s, "        Self {{ ..self, q: self.q.push(Pong((v, v % 2 == 0))) }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action replace_head(self) -> State {{");
    let _ = writeln!(s, "        require self.q.len() > 0;");
    let _ = writeln!(s, "        require self.q[0] != Nop;");
    let _ = writeln!(s, "        Self {{ ..self, q: self.q.update(0, Nop) }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action deliver(self) -> State {{");
    let _ = writeln!(s, "        require self.q.len() > 0;");
    let _ = writeln!(s, "        let h = self.q.head();");
    let _ = writeln!(s, "        let v = msg_val(h);");
    let _ = writeln!(
        s,
        "        let next_ack = if self.acked < {cap} {{ self.acked + 1 }} else {{ self.acked }};"
    );
    let _ = writeln!(
        s,
        "        let rest = if self.q.len() > 1 {{ self.q.slice(1, self.q.len()) }} else {{ self.q.tail() }};"
    );
    let _ = writeln!(s, "        Self {{ ..self, q: rest, last: Some(v), acked: next_ack }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action clear_last(self) -> State {{");
    let _ = writeln!(s, "        require let Some(v) = self.last;");
    let _ = writeln!(s, "        require v >= 0;");
    let _ = writeln!(s, "        Self {{ ..self, last: None }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action send_any(self) -> State {{");
    let _ = writeln!(s, "        any v: 0..={max_item} {{ self.enq_ping(v), self.enq_pong(v) }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(
        s,
        "        any {{ self.send_any(), self.replace_head(), self.deliver(), self.clear_last() }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn queue_bounded(self) -> Bool {{");
    let _ = writeln!(
        s,
        "        self.q.len() <= {check_cap} && self.q.elements().len() <= self.q.len()"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn last_in_range(self) -> Bool {{");
    let _ = writeln!(s, "        match self.last {{");
    let _ = writeln!(s, "            None => true,");
    let _ = writeln!(s, "            Some(v) => v >= 0 && v <= {max_item},");
    let _ = writeln!(s, "        }}");
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::queue_bounded, State::last_in_range];");
    let _ = writeln!(s, "    deadlock = {deadlock};");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 3: All fixed-width bitvecs (`u8`, `u16`, `u32`, `u64`, `i8`, `i16`, `i32`, `i64`):
/// wrapping, saturating, shifts, bitwise ops, signed/unsigned ordering, `to_int()`.
fn synth_bitvec_widths(rng: &mut Rng) -> String {
    let (uty, ity, usuf, isuf) = *rng.pick(&[
        ("u8", "i8", "u8", "i8"),
        ("u16", "i16", "u16", "i16"),
        ("u32", "i32", "u32", "i32"),
        ("u64", "i64", "u64", "i64"),
    ]);
    let step_v = rng.range(1, 5);
    let mask = rng.range(7, 31);
    let init_v = rng.range(0, 7);
    let max_steps = rng.range(3, 5);
    let fail_inv = rng.chance(20);
    let bound = if fail_inv { mask - 1 } else { mask };

    let mut s = String::new();
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    acc: {uty},");
    let _ = writeln!(s, "    signed: {ity},");
    let _ = writeln!(s, "    steps: 0..={max_steps},");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(s, "        State {{ acc: {init_v}{usuf}, signed: 0{isuf}, steps: 0 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action add_wrap(self) -> State {{");
    let _ = writeln!(s, "        require self.steps < {max_steps};");
    let _ =
        writeln!(s, "        let next_acc = self.acc.wrapping_add({step_v}{usuf}) & {mask}{usuf};");
    let _ = writeln!(s, "        let next_signed = self.signed.wrapping_add(2{isuf});");
    let _ = writeln!(
        s,
        "        Self {{ ..self, acc: next_acc, signed: next_signed, steps: self.steps + 1 }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action sub_sat(self) -> State {{");
    let _ = writeln!(s, "        require self.steps < {max_steps};");
    let _ = writeln!(s, "        let next_acc = self.acc.saturating_sub(1{usuf});");
    let _ = writeln!(s, "        let next_signed = self.signed.saturating_sub(3{isuf});");
    let _ = writeln!(
        s,
        "        Self {{ ..self, acc: next_acc, signed: next_signed, steps: self.steps + 1 }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action bit_mix(self) -> State {{");
    let _ = writeln!(s, "        require self.steps < {max_steps};");
    let _ = writeln!(
        s,
        "        let next_acc = (((self.acc ^ {step_v}{usuf}) | (self.acc >> 1{usuf})) & {mask}{usuf});"
    );
    let _ = writeln!(s, "        let q = self.acc / 2{usuf};");
    let _ = writeln!(s, "        let r = self.acc % 2{usuf};");
    let _ = writeln!(s, "        let inv_bits = (!self.acc) & {mask}{usuf};");
    let _ = writeln!(
        s,
        "        let _neg_ok = (-self.signed) <= 100{isuf} && inv_bits <= {mask}{usuf} && self.acc >= 0{usuf} && q <= self.acc && r < 2{usuf};"
    );
    let _ = writeln!(s, "        let next_signed = self.signed.wrapping_mul(-1{isuf});");
    let _ = writeln!(
        s,
        "        Self {{ ..self, acc: next_acc, signed: next_signed, steps: self.steps + 1 }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(s, "        any {{ self.add_wrap(), self.sub_sat(), self.bit_mix() }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn acc_masked(self) -> Bool {{");
    let _ = writeln!(s, "        let wide = self.acc.to_u64();");
    let _ = writeln!(
        s,
        "        let zero_tag = match self.acc {{ 0{usuf} => true, _ => self.acc > 0{usuf} }};"
    );
    let _ = writeln!(
        s,
        "        zero_tag && wide >= 0u64 && self.acc.to_int() <= {bound} && self.signed.to_int() >= -100"
    );
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::acc_masked];");
    let _ = writeln!(s, "    deadlock = false;");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 4: IEEE-754 (`f32`, `f64`, `f16`) and OCP FP8 (`f8`) floating-point operations:
/// arithmetic, rounding, casts, `to_bits`/`from_bits`, `total_eq`, `-0.0`, `nan`, `inf`.
fn synth_floats_ieee_fp8(rng: &mut Rng) -> String {
    let ft = *rng.pick(&["f32", "f64", "f16"]);
    let max_steps = rng.range(3, 5);
    let use_specials = rng.chance(55);
    let inject_bug = rng.chance(20);

    let mut s = String::new();
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    x: {ft},");
    let _ = writeln!(s, "    low: f8,");
    let _ = writeln!(s, "    steps: 0..={max_steps},");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(
        s,
        "        State {{ x: {ft}::from_int(1), low: {ft}::from_int(1).to_f8(), steps: 0 }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action add_half(self) -> State {{");
    let _ = writeln!(s, "        require self.steps < {max_steps};");
    let _ = writeln!(s, "        require self.x.is_finite();");
    let _ = writeln!(s, "        let half = {ft}::from_int(1) / {ft}::from_int(2);");
    let _ = writeln!(s, "        let nx = (self.x + half).trunc();");
    let _ = writeln!(s, "        Self {{ ..self, x: nx, low: nx.to_f8(), steps: self.steps + 1 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action neg_zero_or_sqrt(self) -> State {{");
    let _ = writeln!(s, "        require self.steps < {max_steps};");
    let _ = writeln!(
        s,
        "        let nx = if self.x.is_finite() {{ -self.x }} else {{ {ft}::from_int(0) }};"
    );
    let _ = writeln!(s, "        let rt = {ft}::from_bits(nx.to_bits());");
    let _ = writeln!(s, "        Self {{ ..self, x: rt, steps: self.steps + 1 }}");
    let _ = writeln!(s, "    }}");

    if use_specials {
        let _ = writeln!(s, "    action make_special(self) -> State {{");
        let _ = writeln!(s, "        require self.steps < {max_steps};");
        let _ = writeln!(
            s,
            "        let nx = if self.steps % 2 == 0 {{ {ft}::nan() }} else {{ {ft}::inf() }};"
        );
        let _ = writeln!(s, "        Self {{ ..self, x: nx, steps: self.steps + 1 }}");
        let _ = writeln!(s, "    }}");
    }

    let _ = writeln!(s, "    action next(self) -> State {{");
    if use_specials {
        let _ = writeln!(
            s,
            "        any {{ self.add_half(), self.neg_zero_or_sqrt(), self.make_special() }}"
        );
    } else {
        let _ = writeln!(s, "        any {{ self.add_half(), self.neg_zero_or_sqrt() }}");
    }
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn float_sanity(self) -> Bool {{");
    let _ = writeln!(s, "        let z = 0.0{ft};");
    let _ = writeln!(s, "        let one = {ft}::from_int(1);");
    let _ = writeln!(s, "        let fpat = match self.x {{ 0.0{ft} => true, _ => true }};");
    let _ = writeln!(
        s,
        "        let finite_checks = if self.x.is_finite() {{ let a = self.x.abs(); let s = (a + one).sqrt(); let m = (a * one - z) % one; a.floor() <= a.ceil() && a.round().min(a.max(z)) >= z && s >= one && m >= z && a.to_int() >= 0 && (a == a) && !(a != a) && !(a < z) && (a <= a) && (s > z) }} else {{ true }};"
    );
    if inject_bug {
        let _ = writeln!(
            s,
            "        fpat && self.x.is_finite() && finite_checks && self.x.total_eq(self.x)"
        );
    } else {
        let _ = writeln!(
            s,
            "        fpat && finite_checks && self.x.total_eq(self.x) && (self.x.is_nan() || self.x.is_finite() || self.x.is_infinite())"
        );
    }
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::float_sanity];");
    let _ = writeln!(s, "    deadlock = false;");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 5: Exact `Rational` arithmetic, rounding (`floor`, `ceil`, `trunc`, `round`),
/// `num`, `den`, `abs`, `is_int`, ordering, and conversion `.to_rational()`.
fn synth_rationals(rng: &mut Rng) -> String {
    let max_steps = rng.range(3, 5);
    let den = rng.range(2, 5);
    let inject_bug = rng.chance(20);

    let mut s = String::new();
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    q: Rational,");
    let _ = writeln!(s, "    steps: 0..={max_steps},");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(s, "        State {{ q: Rational::new(1, {den}), steps: 0 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action add_frac(self) -> State {{");
    let _ = writeln!(s, "        require self.steps < {max_steps};");
    let _ = writeln!(s, "        let delta = Rational::new(self.steps + 1, {den});");
    let _ = writeln!(s, "        let adj = (self.q + delta) - Rational::new(self.steps, {den});");
    let _ = writeln!(s, "        Self {{ q: adj / Rational::from_int(1), steps: self.steps + 1 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action scale_neg(self) -> State {{");
    let _ = writeln!(s, "        require self.steps < {max_steps};");
    let _ = writeln!(s, "        let half = Rational::new(1, 2);");
    let _ = writeln!(s, "        Self {{ q: -(self.q * half), steps: self.steps + 1 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action snap_floor(self) -> State {{");
    let _ = writeln!(s, "        require self.steps < {max_steps};");
    let _ = writeln!(s, "        let f = self.q.floor().to_rational();");
    let _ = writeln!(s, "        Self {{ q: f, steps: self.steps + 1 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(s, "        any {{ self.add_frac(), self.scale_neg(), self.snap_floor() }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn rat_invariants(self) -> Bool {{");
    let _ = writeln!(s, "        let rpat = match self.q {{ 0 => true, _ => true }};");
    let _ = writeln!(
        s,
        "        let z = Rational::from_int(0); let ok = rpat && self.q.den() > 0 && (self.q.num() != 0 || self.q.is_int()) && self.q.floor() <= self.q.ceil() && self.q.round() >= self.q.floor() && self.q.abs() >= z && !(self.q.abs() < z) && (self.q.abs() <= self.q.abs()) && (self.q.abs() + Rational::from_int(1) > z) && (self.q.trunc() <= self.q.ceil());"
    );
    if inject_bug {
        let _ = writeln!(s, "        ok && self.q.is_int()");
    } else {
        let _ = writeln!(s, "        ok");
    }
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::rat_invariants];");
    let _ = writeln!(s, "    deadlock = false;");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 6: Unicode `Char` & UTF-8 `String` operations (ASCII + multi-byte UTF-8).
fn synth_unicode_text(rng: &mut Rng) -> String {
    let max_len = rng.range(3, 5);
    let inject_bug = rng.chance(20);

    let mut s = String::new();
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    text: String,");
    let _ = writeln!(s, "    ch: Char,");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(s, "        State {{ text: \"hi\", ch: 'a' }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action append_ascii(self) -> State {{");
    let _ = writeln!(s, "        require self.text.len() < {max_len};");
    let _ = writeln!(s, "        Self {{ text: self.text ++ self.ch.to_string(), ch: 'b' }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action append_unicode(self) -> State {{");
    let _ = writeln!(s, "        require self.text.len() < {max_len};");
    let _ = writeln!(
        s,
        "        let next_ch = match Char::from_code(128406) {{ Some(c) => c, None => 'x' }};"
    );
    let _ =
        writeln!(s, "        Self {{ text: self.text.concat(next_ch.to_string()), ch: next_ch }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action trim_first(self) -> State {{");
    let _ = writeln!(s, "        require self.text.len() > 1;");
    let _ = writeln!(s, "        let first = self.text[0];");
    let _ = writeln!(s, "        let sliced = self.text.slice(1, self.text.len());");
    let _ = writeln!(s, "        Self {{ text: String::from_chars(sliced.chars()), ch: first }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(
        s,
        "        any {{ self.append_ascii(), self.append_unicode(), self.trim_first() }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn utf8_ok(self) -> Bool {{");
    let _ = writeln!(
        s,
        "        let c_pat = match self.ch {{ 'a' => true, _ => self.ch.is_ascii() || self.ch.len_utf8() > 1 }};"
    );
    let _ = writeln!(
        s,
        "        let s_pat = match self.text {{ \"hi\" => true, _ => self.text.ends_with(\"a\") || self.text.len() >= 1 }};"
    );
    let _ = writeln!(
        s,
        "        let ord_ok = (self.text <= self.text) && (self.text >= self.text) && !(self.text < self.text) && !(self.text > self.text);"
    );
    if inject_bug {
        let _ = writeln!(
            s,
            "        c_pat && s_pat && ord_ok && self.text.len() == self.text.byte_len()"
        );
    } else {
        let _ = writeln!(
            s,
            "        c_pat && s_pat && ord_ok && self.text.len() <= {max_len} && self.text.byte_len() >= self.text.len() && self.text.bytes().len() == self.text.byte_len() && self.ch.len_utf8() >= 1 && self.ch.code() >= 0 && (self.text.starts_with(\"h\") ==> self.text.contains(\"h\"))"
        );
    }
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::utf8_ok];");
    let _ = writeln!(s, "    deadlock = false;");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 7: LTL Liveness (`always`, `eventually`, `leads_to`, `all`/`exists` temporal),
/// `weakly_fair`, `strongly_fair`, `view`, and `terminal` with `deadlock = true`.
fn synth_liveness_fairness_terminal(rng: &mut Rng) -> String {
    let target = rng.range(2, 3);
    let use_leads_to = rng.chance(55);

    let mut s = String::new();
    let _ = writeln!(s, "type Lane;");
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    pos: 0..={target},");
    let _ = writeln!(s, "    stalled: Bool,");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(s, "        State {{ pos: 0, stalled: false }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action advance(self) -> State {{");
    let _ = writeln!(s, "        require !self.stalled && self.pos < {target};");
    let _ = writeln!(s, "        Self {{ ..self, pos: self.pos + 1 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action toggle_stall(self) -> State {{");
    let _ = writeln!(s, "        require self.pos < {target};");
    let _ = writeln!(s, "        Self {{ ..self, stalled: !self.stalled }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action restart(self) -> State {{");
    let _ = writeln!(s, "        require self.pos == {target};");
    let _ = writeln!(s, "        Self {{ pos: 0, stalled: false }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(s, "        any {{ self.advance(), self.toggle_stall(), self.restart() }}");
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "    action next_term(self) -> State {{");
    let _ = writeln!(s, "        any {{ self.advance(), self.toggle_stall() }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn is_done(self) -> Bool {{ self.pos == {target} }}");
    let _ = writeln!(s, "    fn at_start(self) -> Bool {{ self.pos == 0 }}");
    let _ = writeln!(s, "    fn lane_ok(self, _l: Lane) -> Bool {{ self.pos <= {target} }}");
    let _ = writeln!(s, "    fn step_ok(self, next: State) -> Bool {{ next.pos <= {target} }}");
    let _ = writeln!(s, "    fn proj_view(self) -> 0..={target} {{ self.pos }}");

    let _ = writeln!(s, "    fn live_prop() -> Temporal {{");
    if use_leads_to {
        let _ = writeln!(
            s,
            "        leads_to(State::at_start, State::is_done) && always(State::step_ok) && always(!State::at_start || State::at_start) && (always(State::at_start) ==> eventually(State::at_start))"
        );
    } else {
        let _ = writeln!(
            s,
            "        eventually(State::is_done) && always(State::step_ok) && leads_to(State::at_start, State::is_done) && always(!State::at_start || State::at_start) && (always(State::at_start) ==> eventually(State::at_start))"
        );
    }
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn quant_prop() -> Temporal {{");
    let _ = writeln!(
        s,
        "        (all l: Lane {{ always(fn(s: State) {{ s.lane_ok(l) }}) }}) && (exists l: Lane {{ eventually(fn(s: State) {{ s.lane_ok(l) }}) }})"
    );
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    type Lane = {{l1, l2}};");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    properties = [State::live_prop, State::quant_prop];");
    let _ = writeln!(
        s,
        "    fairness = [strongly_fair(State::advance), weakly_fair(State::toggle_stall)];"
    );
    let _ = writeln!(s, "    deadlock = false;");
    let _ = writeln!(s, "    view = State::proj_view;");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m_term {{");
    let _ = writeln!(s, "    type Lane = {{l1, l2}};");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next_term;");
    let _ = writeln!(s, "    deadlock = true;");
    let _ = writeln!(s, "    terminal = State::is_done;");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 8: Branching-time temporal logic (`possibly`, `always`, `inevitably`,
/// `potentially_always`, `possibly_next`, `possibly_fair`, `within`).
fn synth_branching(rng: &mut Rng) -> String {
    let target = rng.range(2, 3);
    let bound = target + 2;

    let mut s = String::new();
    let _ = writeln!(s, "struct State {{ x: 0..={target}, armed: Bool }}");
    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{ State {{ x: 0, armed: false }} }}");
    let _ = writeln!(
        s,
        "    action arm(self) -> State {{ require !self.armed; Self {{ ..self, armed: true }} }}"
    );
    let _ = writeln!(
        s,
        "    action inc(self) -> State {{ require self.armed && self.x < {target}; Self {{ ..self, x: self.x + 1 }} }}"
    );
    let _ = writeln!(
        s,
        "    action reset(self) -> State {{ require self.x == {target}; Self {{ x: 0, armed: false }} }}"
    );
    let _ = writeln!(
        s,
        "    action next(self) -> State {{ any {{ self.arm(), self.inc(), self.reset() }} }}"
    );
    let _ = writeln!(s, "    fn is_goal(self) -> Bool {{ self.x == {target} }}");
    let _ = writeln!(s, "    fn is_armed(self) -> Bool {{ self.armed }}");
    let _ = writeln!(s, "    fn is_valid(self) -> Bool {{ self.x <= {target} }}");
    let _ =
        writeln!(s, "    fn p_always_poss() -> Temporal {{ always(possibly(State::is_goal)) }}");
    let _ = writeln!(
        s,
        "    fn p_within() -> Temporal {{ within({bound}) {{ possibly(State::is_goal) }} }}"
    );
    let _ = writeln!(s, "    fn p_inev() -> Temporal {{ inevitably(State::is_valid) }}");
    let _ = writeln!(s, "    fn p_pot() -> Temporal {{ potentially_always(State::is_valid) }}");
    let _ = writeln!(s, "    fn p_next() -> Temporal {{ possibly_next(State::is_armed) }}");
    let _ = writeln!(s, "    fn p_fair() -> Temporal {{ possibly_fair(State::is_goal) }}");
    let _ = writeln!(s, "}}");
    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(
        s,
        "    properties = [State::p_always_poss, State::p_within, State::p_inev, State::p_pot, State::p_next, State::p_fair];"
    );
    let _ = writeln!(s, "    deadlock = false;");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 9: Past-time history logic (`once`, `historically`, `since`, `previously`,
/// `weak_previously`, `prev_distinct`).
fn synth_past_history(rng: &mut Rng) -> String {
    let target = rng.range(2, 3);

    let mut s = String::new();
    let _ = writeln!(s, "struct State {{ x: 0..={target}, armed: Bool }}");
    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{ State {{ x: 0, armed: false }} }}");
    let _ = writeln!(
        s,
        "    action arm(self) -> State {{ require !self.armed; Self {{ ..self, armed: true }} }}"
    );
    let _ = writeln!(
        s,
        "    action inc(self) -> State {{ require self.armed && self.x < {target}; Self {{ ..self, x: self.x + 1 }} }}"
    );
    let _ = writeln!(
        s,
        "    action reset(self) -> State {{ require self.x == {target}; Self {{ x: 0, armed: false }} }}"
    );
    let _ = writeln!(
        s,
        "    action next(self) -> State {{ any {{ self.arm(), self.inc(), self.reset() }} }}"
    );
    let _ = writeln!(s, "    fn is_goal(self) -> Bool {{ self.x == {target} }}");
    let _ = writeln!(s, "    fn is_armed(self) -> Bool {{ self.armed }}");
    let _ = writeln!(s, "    fn is_zero(self) -> Bool {{ self.x == 0 }}");
    let _ = writeln!(s, "    fn is_valid(self) -> Bool {{ self.x <= {target} }}");
    let _ = writeln!(
        s,
        "    fn p_once() -> Temporal {{ always(State::is_goal ==> once(State::is_armed)) }}"
    );
    let _ = writeln!(s, "    fn p_hist() -> Temporal {{ always(historically(State::is_valid)) }}");
    let _ = writeln!(
        s,
        "    fn p_since() -> Temporal {{ always(since(State::is_valid, State::is_zero)) }}"
    );
    let _ =
        writeln!(s, "    fn p_prev() -> Temporal {{ always(weak_previously(State::is_valid)) }}");
    let _ = writeln!(
        s,
        "    fn p_p2() -> Temporal {{ always(!State::is_goal || previously(State::is_armed)) }}"
    );
    let _ = writeln!(
        s,
        "    fn p_pdist() -> Temporal {{ always(!State::is_goal || prev_distinct(State::is_armed)) }}"
    );
    let _ = writeln!(s, "}}");
    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(
        s,
        "    properties = [State::p_once, State::p_hist, State::p_since, State::p_prev, State::p_p2, State::p_pdist];"
    );
    let _ = writeln!(s, "    deadlock = false;");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 10: Qualitative probabilistic MDP (`random` step + `almost_surely`,
/// `positively_all`, `positively_exists`).
fn synth_probabilistic_mdp(rng: &mut Rng) -> String {
    let target = rng.range(2, 3);

    let mut s = String::new();
    let _ = writeln!(s, "const FACES: Set<Int> = {{0, 1}};");
    let _ = writeln!(s, "struct State {{ x: 0..={target} }}");
    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{ State {{ x: 0 }} }}");
    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(s, "        any {{");
    let _ = writeln!(
        s,
        "            {{ require self.x < {target}; random d in FACES {{ State {{ x: self.x + d }} }} }},"
    );
    let _ = writeln!(s, "            {{ require self.x == {target}; State {{ x: 0 }} }},");
    let _ = writeln!(s, "        }}");
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "    fn is_goal(self) -> Bool {{ self.x == {target} }}");
    let _ =
        writeln!(s, "    fn p_as() -> Temporal {{ almost_surely(eventually(State::is_goal)) }}");
    let _ =
        writeln!(s, "    fn p_pa() -> Temporal {{ positively_all(eventually(State::is_goal)) }}");
    let _ = writeln!(
        s,
        "    fn p_pe() -> Temporal {{ positively_exists(eventually(State::is_goal)) }}"
    );
    let _ = writeln!(s, "}}");
    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    properties = [State::p_as, State::p_pa, State::p_pe];");
    let _ = writeln!(s, "    deadlock = false;");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 9: Nested structs, deep path updates, map comprehensions, `.keys()`,
/// `.contains_key()`, `.remove()`, `enabled(..)`, and `Set`/`Seq`/`Map` HOFs.
fn synth_nested_maps_hofs_enabled(rng: &mut Rng) -> String {
    let max_n = rng.range(2, 3);
    let inject_bug = rng.chance(20);
    let cap = if inject_bug { max_n - 1 } else { max_n };

    let mut s = String::new();
    let _ = writeln!(s, "type Node;");
    let _ = writeln!(s, "const PRIMARY: Node;");
    let _ = writeln!(s, "struct Slot {{ val: 0..={max_n}, active: Bool }}");
    let _ = writeln!(s, "fn sum_down(k: Int) -> Int {{");
    let _ = writeln!(s, "    if k <= 0 {{ 0 }} else {{ k + sum_down(k - 1) }}");
    let _ = writeln!(s, "}}");
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    slots: Map<Node, Slot>,");
    let _ = writeln!(s, "    log: Seq<Int>,");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(
        s,
        "        State {{ slots: {{ n -> Slot {{ val: 0, active: false }} for n: Node }}, log: [] }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action activate(self, n: Node) -> State {{");
    let _ = writeln!(s, "        require self.slots.contains_key(n);");
    let _ = writeln!(s, "        require !self.slots[n].active;");
    let _ = writeln!(s, "        let cur = self.slots[n];");
    let _ = writeln!(
        s,
        "        Self {{ ..self, slots: self.slots.update(n, Slot {{ ..cur, active: true }}) }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action bump(self, n: Node) -> State {{");
    let _ = writeln!(s, "        require self.slots.contains_key(n);");
    let _ = writeln!(s, "        let cur = self.slots[n];");
    let _ = writeln!(s, "        require cur.active && cur.val < {max_n};");
    let _ = writeln!(
        s,
        "        let next_log = if self.log.len() < 3 {{ self.log.push(cur.val + 1) }} else {{ self.log }};"
    );
    let _ = writeln!(
        s,
        "        Self {{ slots: self.slots.update(n, Slot {{ ..cur, val: cur.val + 1 }}), log: next_log }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action drop_node(self, n: Node) -> State {{");
    let _ = writeln!(s, "        require self.slots.contains_key(n);");
    let _ = writeln!(s, "        require self.slots[n].val == {max_n};");
    let _ = writeln!(s, "        Self {{ ..self, slots: self.slots.remove(n) }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ =
        writeln!(s, "        any n: Node {{ self.activate(n), self.bump(n), self.drop_node(n) }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn hof_and_enabled(self) -> Bool {{");
    let _ = writeln!(
        s,
        "        let ks = self.slots.keys().filter(fn(k: Node) {{ self.slots[k].val <= {cap} }});"
    );
    let _ = writeln!(s, "        let vals = self.log.map(fn(x: Int) {{ x + 1 }});");
    let _ = writeln!(s, "        let tiny_map: Map<Int, Int> = {{ 0 -> 1 }};");
    let _ = writeln!(s, "        let all_maps = maps({{0}}, {{0, 1}});");
    let _ = writeln!(
        s,
        "        let pat_ok = all k in self.slots.keys() {{ match self.slots[k] {{ Slot {{ active: true, .. }} => true, Slot {{ active: false, .. }} => true }} }};"
    );
    let _ = writeln!(
        s,
        "        let any_en = exists n: Node {{ enabled(self.activate(n)) || enabled(self.bump(n)) || enabled(self.drop_node(n)) }};"
    );
    let _ = writeln!(
        s,
        "        (PRIMARY == PRIMARY) && pat_ok && tiny_map[0] == 1 && all_maps.len() == 2 && sum_down(self.log.len()) >= 0 && ks.len() == self.slots.len() && vals.len() == self.log.len() && (self.slots.is_empty() ==> !any_en)"
    );
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    type Node = {{n1, n2}};");
    let _ = writeln!(s, "    const PRIMARY = n1;");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::hof_and_enabled];");
    let _ = writeln!(s, "    deadlock = false;");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 10: Generics (`type Result<T, E>`, `type Pair<A, B>`), generic `fn`, and `trait`
/// dispatch (`trait` + `impl Trait for T`).
fn synth_generics_traits(rng: &mut Rng) -> String {
    let max_n = rng.range(2, 4);
    let inject_bug = rng.chance(20);
    let inv_cap = if inject_bug { max_n - 1 } else { max_n };

    let mut s = String::new();
    let _ = writeln!(s, "type Res<T, E> = | Ok(T) | Err(E)");
    let _ = writeln!(s, "type Pair<A, B> = (A, B);");
    let _ = writeln!(s, "trait Meter {{");
    let _ = writeln!(s, "    fn level(self) -> Int;");
    let _ = writeln!(s, "}}");
    let _ = writeln!(s, "struct Counter {{ v: 0..={max_n} }}");
    let _ = writeln!(s, "impl Meter for Counter {{");
    let _ = writeln!(s, "    fn level(self) -> Int {{ self.v }}");
    let _ = writeln!(s, "}}");
    let _ = writeln!(s, "fn unwrap_or<T>(r: Res<T, Bool>, fallback: T) -> T {{");
    let _ = writeln!(s, "    match r {{ Ok(x) => x, Err(_) => fallback }}");
    let _ = writeln!(s, "}}");
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    c: Counter,");
    let _ = writeln!(s, "    status: Res<0..={max_n}, Bool>,");
    let _ = writeln!(s, "    meta: Pair<0..={max_n}, Bool>,");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(
        s,
        "        State {{ c: Counter {{ v: 0 }}, status: Res::<0..={max_n}, Bool>::Ok(0), meta: (0, true) }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action inc(self) -> State {{");
    let _ = writeln!(s, "        require self.c.level() < {max_n};");
    let _ = writeln!(s, "        let nv = self.c.v + 1;");
    let _ = writeln!(
        s,
        "        Self {{ c: Counter {{ v: nv }}, status: Ok(nv), meta: (nv, nv % 2 == 0) }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action fault(self) -> State {{");
    let _ = writeln!(s, "        require self.c.level() > 0;");
    let _ = writeln!(s, "        Self {{ ..self, status: Err(false), meta: (self.c.v, false) }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(s, "        any {{ self.inc(), self.fault() }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn ok_inv(self) -> Bool {{");
    let _ = writeln!(
        s,
        "        unwrap_or(self.status, self.c.level()) <= {inv_cap} && self.meta.0 == self.c.level()"
    );
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::ok_inv];");
    let _ = writeln!(s, "    deadlock = false;");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 11: COI dead fields, `#ghost` history, recursive pure `fn`, `view`, `constraints`,
/// `step_constraints`, `assumptions`, and `inductive` invariants (great for `--prove` too!).
fn synth_coi_ghost_inductive(rng: &mut Rng) -> String {
    let max_n = rng.range(3, 5);
    let use_view = rng.chance(30);
    let fn_name = *rng.pick(&["tri", "sum_down", "accum_fn", "z_helper"]);

    let mut s = String::new();
    let _ = writeln!(s, "const CAP: Int;");
    let _ = writeln!(s, "fn {fn_name}(k: Int) -> Int {{");
    let _ = writeln!(s, "    if k <= 0 {{ 0 }} else {{ k + {fn_name}(k - 1) }}");
    let _ = writeln!(s, "}}");
    let _ = writeln!(s, "fn cap_positive() -> Bool {{ CAP >= 1 }}");

    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    n: 0..=CAP,");
    let _ = writeln!(s, "    acc: Int,");
    let _ = writeln!(s, "    dead_a: 0..=CAP,");
    let _ = writeln!(s, "    #history: Seq<Int>,");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(s, "        State {{ n: 0, acc: 0, dead_a: 0, #history: [] }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action inc(self) -> State {{");
    let _ = writeln!(s, "        require self.n < CAP;");
    let _ = writeln!(s, "        let nn = self.n + 1;");
    let _ = writeln!(
        s,
        "        Self {{ ..self, n: nn, acc: self.acc + nn, dead_a: nn, #history: self.#history.push(nn) }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action bump_dead(self) -> State {{");
    let _ = writeln!(s, "        require self.dead_a < CAP;");
    let _ = writeln!(s, "        Self {{ ..self, dead_a: self.dead_a + 1 }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(s, "        any {{ self.inc(), self.bump_dead() }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn matches_closed_form(self) -> Bool {{");
    let _ = writeln!(s, "        self.acc == {fn_name}(self.n) && self.#history.len() == self.n");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn non_neg(self) -> Bool {{ self.acc >= 0 && self.n >= 0 }}");

    let _ = writeln!(s, "    fn cap_c(self) -> Bool {{ self.n <= CAP }}");
    let _ = writeln!(s, "    fn step_c(self, next: State) -> Bool {{ next.n >= self.n }}");
    if use_view {
        let _ = writeln!(s, "    fn state_view(self) -> (Int, Int) {{ (self.n, self.acc) }}");
    }
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    const CAP = {max_n};");
    let _ = writeln!(s, "    assumptions = [cap_positive];");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::matches_closed_form, State::non_neg];");
    let _ = writeln!(s, "    inductive = [State::non_neg];");
    let _ = writeln!(s, "    constraints = [State::cap_c];");
    let _ = writeln!(s, "    step_constraints = [State::step_c];");
    let _ = writeln!(s, "    hidden = [State::bump_dead];");
    if use_view {
        let _ = writeln!(s, "    view = State::state_view;");
    }
    let _ = writeln!(s, "    deadlock = false;");
    let _ = writeln!(s, "}}");
    s
}

// ============================================================================
// Archetype 12: True Type-Directed Random Program Generator
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RType {
    Range(i64),
    Bool,
    U8,
    SetSmall,
    SeqSmall,
    OptInt,
}

impl RType {
    fn decl(self) -> String {
        match self {
            RType::Range(k) => format!("0..={k}"),
            RType::Bool => "Bool".to_owned(),
            RType::U8 => "u8".to_owned(),
            RType::SetSmall => "Set<0..=2>".to_owned(),
            RType::SeqSmall => "Seq<0..=2>".to_owned(),
            RType::OptInt => "Option<0..=3>".to_owned(),
        }
    }

    fn init_expr(self, rng: &mut Rng) -> String {
        match self {
            RType::Range(k) => format!("{}", rng.range(0, k.min(1))),
            RType::Bool => if rng.chance(50) { "true" } else { "false" }.to_owned(),
            RType::U8 => format!("{}u8", rng.range(0, 5)),
            RType::SetSmall => if rng.chance(50) { "{}" } else { "{0}" }.to_owned(),
            RType::SeqSmall => if rng.chance(50) { "[]" } else { "[0]" }.to_owned(),
            RType::OptInt => if rng.chance(50) { "None" } else { "Some(0)" }.to_owned(),
        }
    }
}

struct FieldSpec {
    name: String,
    ty: RType,
}

/// Generates a completely random, well-typed `.spock` model with arbitrary combinations of fields,
/// nested expression trees (depth 2..=4), actions, guards, invariants, and step_properties.
fn synth_type_directed_random(rng: &mut Rng) -> String {
    let n_fields = rng.range(2, 5) as usize;
    let mut fields = Vec::with_capacity(n_fields);
    for i in 0..n_fields {
        let ty = match rng.usize(6) {
            0 => RType::Range(rng.range(2, 4)),
            1 => RType::Bool,
            2 => RType::U8,
            3 => RType::SetSmall,
            4 => RType::SeqSmall,
            _ => RType::OptInt,
        };
        fields.push(FieldSpec { name: format!("f{i}"), ty });
    }
    // Always include a bounded step counter so random actions stay finite and fast.
    let max_steps = rng.range(3, 5);

    let mut s = String::new();
    let _ = writeln!(s, "struct State {{");
    for f in &fields {
        let _ = writeln!(s, "    {}: {},", f.name, f.ty.decl());
    }
    let _ = writeln!(s, "    _t: 0..={max_steps},");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(s, "        State {{");
    for f in &fields {
        let _ = writeln!(s, "            {}: {},", f.name, f.ty.init_expr(rng));
    }
    let _ = writeln!(s, "            _t: 0,");
    let _ = writeln!(s, "        }}");
    let _ = writeln!(s, "    }}");

    let n_actions = rng.range(2, 4) as usize;
    let mut act_names = Vec::with_capacity(n_actions);
    for a in 0..n_actions {
        let aname = format!("act_{a}");
        let _ = writeln!(s, "    action {aname}(self) -> State {{");
        let _ = writeln!(s, "        require self._t < {max_steps};");
        if rng.chance(60) {
            let guard = gen_bool_expr(&fields, rng, 2);
            let _ = writeln!(s, "        require {guard};");
        }
        let use_let = rng.chance(55);
        if use_let {
            let e = gen_int_expr(&fields, rng, 2);
            let _ = writeln!(s, "        let tmp = {e};");
        }
        let n_updates = rng.range(1, n_fields.min(3) as i64) as usize;
        let mut chosen_idx = Vec::new();
        for _ in 0..n_updates {
            let idx = rng.usize(fields.len());
            if !chosen_idx.contains(&idx) {
                chosen_idx.push(idx);
            }
        }
        let mut updates = Vec::new();
        for idx in chosen_idx {
            let f = &fields[idx];
            let rhs = gen_typed_expr(f.ty, &fields, rng, 2);
            updates.push(format!("{}: {rhs}", f.name));
        }
        updates.push("_t: self._t + 1".to_owned());
        if use_let {
            let _ = writeln!(s, "        require tmp >= -1000;");
        }
        let _ = writeln!(s, "        Self {{ ..self, {} }}", updates.join(", "));
        let _ = writeln!(s, "    }}");
        act_names.push(format!("self.{aname}()"));
    }

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(s, "        any {{ {} }}", act_names.join(", "));
    let _ = writeln!(s, "    }}");

    let n_invs = rng.range(1, 2) as usize;
    let mut inv_names = Vec::new();
    for k in 0..n_invs {
        let iname = format!("inv_{k}");
        let body = gen_bool_expr(&fields, rng, 3);
        let _ = writeln!(s, "    fn {iname}(self) -> Bool {{ {body} }}");
        inv_names.push(format!("State::{iname}"));
    }

    let add_step_prop = rng.chance(40);
    if add_step_prop {
        let _ = writeln!(s, "    fn step_ok(self, next: State) -> Bool {{ next._t >= self._t }}");
    }
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [{}];", inv_names.join(", "));
    if add_step_prop {
        let _ = writeln!(s, "    step_properties = [State::step_ok];");
    }
    let _ = writeln!(s, "    deadlock = {};", rng.chance(25));
    let _ = writeln!(s, "}}");
    s
}

fn gen_int_expr(fields: &[FieldSpec], rng: &mut Rng, depth: usize) -> String {
    if depth == 0 {
        let mut atoms: Vec<String> = vec![format!("{}", rng.range(0, 3))];
        for f in fields {
            match f.ty {
                RType::Range(_) => atoms.push(format!("self.{}", f.name)),
                RType::U8 => atoms.push(format!("self.{}.to_int()", f.name)),
                RType::SetSmall | RType::SeqSmall => atoms.push(format!("self.{}.len()", f.name)),
                RType::OptInt => {
                    atoms.push(format!("match self.{} {{ None => 0, Some(v) => v }}", f.name));
                }
                RType::Bool => {}
            }
        }
        return rng.pick(&atoms).clone();
    }
    match rng.usize(5) {
        0 => {
            let a = gen_int_expr(fields, rng, depth - 1);
            let b = gen_int_expr(fields, rng, depth - 1);
            let op = *rng.pick(&["+", "-"]);
            format!("({a} {op} {b})")
        }
        1 => {
            let c = gen_bool_expr(fields, rng, depth - 1);
            let a = gen_int_expr(fields, rng, depth - 1);
            let b = gen_int_expr(fields, rng, depth - 1);
            format!("(if {c} {{ {a} }} else {{ {b} }})")
        }
        2 => {
            let a = gen_int_expr(fields, rng, depth - 1);
            let d = rng.range(2, 4);
            format!("({a} % {d})")
        }
        3 => {
            let a = gen_int_expr(fields, rng, depth - 1);
            format!("{{ let __v = {a}; __v + 1 }}")
        }
        _ => gen_int_expr(fields, rng, 0),
    }
}

fn gen_bool_expr(fields: &[FieldSpec], rng: &mut Rng, depth: usize) -> String {
    if depth == 0 {
        let mut atoms: Vec<String> = vec!["true".to_owned(), "false".to_owned()];
        for f in fields {
            match f.ty {
                RType::Bool => atoms.push(format!("self.{}", f.name)),
                RType::Range(k) => atoms.push(format!("self.{} <= {k}", f.name)),
                RType::U8 => atoms.push(format!("self.{} < 32u8", f.name)),
                RType::SetSmall => atoms.push(format!("0 in self.{}", f.name)),
                RType::SeqSmall => atoms.push(format!("self.{}.len() <= 3", f.name)),
                RType::OptInt => atoms.push(format!("self.{} != None", f.name)),
            }
        }
        return rng.pick(&atoms).clone();
    }
    match rng.usize(5) {
        0 => {
            let a = gen_int_expr(fields, rng, depth - 1);
            let b = gen_int_expr(fields, rng, depth - 1);
            let op = *rng.pick(&["<=", "<", "==", "!=", ">="]);
            format!("({a} {op} {b})")
        }
        1 => {
            let a = gen_bool_expr(fields, rng, depth - 1);
            let b = gen_bool_expr(fields, rng, depth - 1);
            let op = *rng.pick(&["&&", "||", "==>"]);
            format!("({a} {op} {b})")
        }
        2 => {
            let a = gen_bool_expr(fields, rng, depth - 1);
            format!("(!({a}))")
        }
        3 => {
            let q = *rng.pick(&["all", "exists"]);
            let k = rng.range(1, 2);
            let rhs = gen_int_expr(fields, rng, 0);
            format!("{q} x in 0..={k} {{ x <= {rhs} || x == 0 }}")
        }
        _ => gen_bool_expr(fields, rng, 0),
    }
}

fn gen_typed_expr(ty: RType, fields: &[FieldSpec], rng: &mut Rng, depth: usize) -> String {
    match ty {
        RType::Range(k) => {
            let e = gen_int_expr(fields, rng, depth.min(1));
            let c = gen_bool_expr(fields, rng, 1);
            let safe_v = rng.range(0, k);
            format!("if {c} && ({e}) >= 0 && ({e}) <= {k} {{ {e} }} else {{ {safe_v} }}")
        }
        RType::Bool => gen_bool_expr(fields, rng, depth),
        RType::U8 => {
            let u_fields: Vec<&str> =
                fields.iter().filter(|f| f.ty == RType::U8).map(|f| f.name.as_str()).collect();
            let base =
                if let Some(n) = u_fields.first() { format!("self.{n}") } else { "1u8".to_owned() };
            let imm = rng.range(1, 7);
            match rng.usize(3) {
                0 => format!("({base}.wrapping_add({imm}u8) & 15u8)"),
                1 => format!("({base}.saturating_sub({imm}u8))"),
                _ => format!("(({base} ^ {imm}u8) & 15u8)"),
            }
        }
        RType::SetSmall => {
            let s_fields: Vec<&str> = fields
                .iter()
                .filter(|f| f.ty == RType::SetSmall)
                .map(|f| f.name.as_str())
                .collect();
            let base =
                if let Some(n) = s_fields.first() { format!("self.{n}") } else { "{0}".to_owned() };
            let v = rng.range(0, 2);
            match rng.usize(3) {
                0 => format!("({base} | {{{v}}})"),
                1 => format!("({base} - {{{v}}})"),
                _ => format!("({{ x for x in 0..=2 if x <= {v} }} & ({base} | {{{v}}}))"),
            }
        }
        RType::SeqSmall => {
            let q_fields: Vec<&str> = fields
                .iter()
                .filter(|f| f.ty == RType::SeqSmall)
                .map(|f| f.name.as_str())
                .collect();
            let base =
                if let Some(n) = q_fields.first() { format!("self.{n}") } else { "[]".to_owned() };
            let v = rng.range(0, 2);
            format!("(if {base}.len() < 3 {{ {base}.push({v}) }} else {{ {base}.tail() }})")
        }
        RType::OptInt => {
            let c = gen_bool_expr(fields, rng, 1);
            let v = rng.range(0, 3);
            format!("(if {c} {{ Some({v}) }} else {{ None }})")
        }
    }
}

/// Archetype 12: RFD0026 Actor syntax, structural message typing, configurable transport
/// mailboxes (`Ordered`/`Selective`/`Unordered` × `RepeatsAllowed`/`Deduplicated` ×
/// `Ephemeral`/`Durable` × `Cap(N)`), `&self` PIDs, `send(self, msg)`, `send_all`, and faults.
fn synth_actors(rng: &mut Rng) -> String {
    let n_workers = rng.range(2, 3);
    let workers: Vec<String> = (1..=n_workers).map(|i| format!("w{i}")).collect();
    let ordering = *rng.pick(&["Ordered", "Selective", "Unordered"]);
    let mult = *rng.pick(&["RepeatsAllowed", "Deduplicated"]);
    let durability = *rng.pick(&["Ephemeral", "Durable"]);
    let cap = rng.range(2, 3);
    let use_sym = rng.chance(50);
    let use_self_send = rng.chance(40);
    let use_guard = rng.chance(55);
    let inject_bug = rng.chance(25);

    let mut faults = Vec::new();
    if rng.chance(30) {
        faults.push("drop");
    }
    if rng.chance(25) {
        faults.push("duplicate");
    }
    if rng.chance(25) && ordering != "Unordered" {
        faults.push("reorder");
    }
    if rng.chance(30) {
        faults.push("crash");
    }
    let has_faults = !faults.is_empty();
    let deadlock = !has_faults && rng.chance(55);

    let mut s = String::new();
    let _ = writeln!(s, "type W;");
    let _ = writeln!(s, "type CPhase = | Collecting | Committed | Aborted");
    let _ = writeln!(s, "type WPhase = | Idle | Ready | WCommitted | WAborted");
    let _ = writeln!(s, "struct CoordState {{ phase: CPhase, ready: Set<W>, retries: 0..=2 }}");
    let _ = writeln!(s, "struct WorkerState {{ phase: WPhase }}");

    let _ = writeln!(s, "actor Coord(CoordState) {{");
    let _ =
        writeln!(s, "    init() {{ CoordState {{ phase: Collecting, ready: {{}}, retries: 0 }} }}");
    let _ = writeln!(s, "    done(self) {{ self.phase == Committed || self.phase == Aborted }}");
    let _ = writeln!(s, "    action commit(self) {{");
    if !inject_bug {
        let _ = writeln!(s, "        require all w: W {{ w in self.ready }};");
    } else {
        let _ = writeln!(s, "        require !self.ready.is_empty();");
    }
    let _ = writeln!(s, "        send_all(W, Commit);");
    let _ = writeln!(s, "        CoordState {{ ..self, phase: Committed }}");
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "    action abort(self) {{");
    let _ = writeln!(s, "        send_all(W, Abort);");
    let _ = writeln!(s, "        CoordState {{ ..self, phase: Aborted }}");
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "    loop(self) {{");
    let _ = writeln!(s, "        any {{");
    let _ = writeln!(s, "            receive {{");
    if use_guard {
        let _ = writeln!(
            s,
            "                Vote(w: W) if !(w in self.ready) => CoordState {{ ..self, ready: self.ready | {{w}} }},"
        );
    } else {
        let _ = writeln!(
            s,
            "                Vote(w: W) => CoordState {{ ..self, ready: self.ready | {{w}} }},"
        );
    }
    if use_self_send {
        let _ = writeln!(
            s,
            "                Nudge => CoordState {{ ..self, retries: if self.retries < 2 {{ self.retries + 1 }} else {{ 2 }} }},"
        );
    }
    let _ = writeln!(s, "            }},");
    if use_self_send {
        let _ = writeln!(s, "            {{");
        let _ = writeln!(s, "                require self.retries < 1;");
        let _ = writeln!(s, "                send(self, Nudge);");
        let _ = writeln!(s, "                CoordState {{ ..self, retries: self.retries + 1 }}");
        let _ = writeln!(s, "            }},");
    }
    let _ = writeln!(s, "            self.commit(),");
    let _ = writeln!(s, "            self.abort(),");
    let _ = writeln!(s, "        }}");
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "actor Worker(WorkerState) {{");
    let _ = writeln!(s, "    init() {{ WorkerState {{ phase: Idle }} }}");
    let _ = writeln!(s, "    done(self) {{ self.phase == WCommitted || self.phase == WAborted }}");
    let _ = writeln!(s, "    loop(self) {{");
    let _ = writeln!(s, "        if self.phase == Idle {{");
    let _ = writeln!(s, "            any {{");
    let _ = writeln!(s, "                {{");
    let _ = writeln!(s, "                    send(coord, Vote(&self));");
    let _ = writeln!(s, "                    WorkerState {{ phase: Ready }}");
    let _ = writeln!(s, "                }},");
    let _ = writeln!(s, "                WorkerState {{ phase: WAborted }},");
    let _ = writeln!(s, "            }}");
    let _ = writeln!(s, "        }} else {{");
    let _ = writeln!(s, "            receive {{");
    let _ = writeln!(s, "                Commit => WorkerState {{ phase: WCommitted }},");
    let _ = writeln!(s, "                Abort => WorkerState {{ phase: WAborted }},");
    let _ = writeln!(s, "            }}");
    let _ = writeln!(s, "        }}");
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "struct ActorSys {{ coord: Coord, workers: Map<W, Worker> }}");
    let _ = writeln!(s, "impl ActorSys {{");
    let _ = writeln!(s, "    fn consistent(self) -> Bool {{");
    let _ = writeln!(
        s,
        "        all a: W, b: W {{ !(self.workers[a].phase == WCommitted && self.workers[b].phase == WAborted) }}"
    );
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    type W = {{{}}};", workers.join(", "));
    let _ = writeln!(s, "    init = ActorSys::init;");
    let _ = writeln!(s, "    next = ActorSys::next;");
    let _ = writeln!(s, "    mailbox = [{ordering}, {durability}, {mult}, Cap({cap})];");
    if has_faults {
        let _ = writeln!(s, "    faults = [{}];", faults.join(", "));
    }
    let _ = writeln!(s, "    invariants = [ActorSys::consistent];");
    if use_sym {
        let _ = writeln!(s, "    symmetry = [W];");
    }
    if !deadlock {
        let _ = writeln!(s, "    deadlock = false;");
    }
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 16: `?` try-operator (`Option`/`Result`), nested struct SROA flattening,
/// and disjoint invisible concurrent arms that trigger Peled C0/C1/C2/C3-BFS Partial-Order Reduction.
fn synth_try_op_sroa_por(rng: &mut Rng) -> String {
    let max_local = rng.range(2, 3);
    let max_shared = rng.range(2, 3);
    let inject_bug = rng.chance(25);
    let deadlock = rng.chance(35);
    let inv_cap = if inject_bug { max_shared - 1 } else { max_shared };

    let mut s = String::new();
    let _ = writeln!(s, "struct Worker {{");
    let _ = writeln!(s, "    local: 0..={max_local},");
    let _ = writeln!(s, "    ready: Bool,");
    let _ = writeln!(s, "}}");
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    left: Worker,");
    let _ = writeln!(s, "    right: Worker,");
    let _ = writeln!(s, "    shared: 0..={max_shared},");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "fn try_opt_add(a: Option<Int>, b: Option<Int>) -> Option<Int> {{");
    let _ = writeln!(s, "    let x = a?;");
    let _ = writeln!(s, "    let y = b?;");
    let _ = writeln!(s, "    Some(x + y)");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "fn try_res_inc(r: Result<Int, Bool>) -> Result<Int, Bool> {{");
    let _ = writeln!(s, "    let v = r?;");
    let _ = writeln!(s, "    Ok(v + 1)");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(
        s,
        "        State {{ left: Worker {{ local: 0, ready: false }}, right: Worker {{ local: 0, ready: false }}, shared: 0 }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action left_local(self) -> State {{");
    let _ = writeln!(s, "        require self.left.local < {max_local};");
    let _ = writeln!(
        s,
        "        let nv = match try_opt_add(Some(self.left.local), Some(1)) {{ Some(v) => v, None => self.left.local }};"
    );
    let _ = writeln!(
        s,
        "        Self {{ ..self, left: Worker {{ local: nv, ready: nv == {max_local} }} }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action right_local(self) -> State {{");
    let _ = writeln!(s, "        require self.right.local < {max_local};");
    let _ = writeln!(
        s,
        "        let nv = match try_res_inc(Ok(self.right.local)) {{ Ok(v) => v, Err(_) => self.right.local }};"
    );
    let _ = writeln!(
        s,
        "        Self {{ ..self, right: Worker {{ local: nv, ready: nv == {max_local} }} }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action left_sync(self) -> State {{");
    let _ = writeln!(s, "        require self.left.ready && self.shared < {max_shared};");
    let _ = writeln!(
        s,
        "        Self {{ ..self, left: Worker {{ local: 0, ready: false }}, shared: self.shared + 1 }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action right_sync(self) -> State {{");
    let _ = writeln!(s, "        require self.right.ready && self.shared < {max_shared};");
    let _ = writeln!(
        s,
        "        Self {{ ..self, right: Worker {{ local: 0, ready: false }}, shared: self.shared + 1 }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(
        s,
        "        any {{ self.left_local(), self.right_local(), self.left_sync(), self.right_sync() }}"
    );
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn shared_ok(self) -> Bool {{");
    let _ = writeln!(
        s,
        "        let none_check = match try_opt_add(None, Some(1)) {{ None => true, Some(_) => false }};"
    );
    let _ = writeln!(
        s,
        "        let err_check = match try_res_inc(Err(true)) {{ Err(b) => b, Ok(_) => false }};"
    );
    let _ = writeln!(s, "        none_check && err_check && self.shared <= {inv_cap}");
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::shared_ok];");
    let _ = writeln!(s, "    deadlock = {deadlock};");
    let _ = writeln!(s, "}}");
    s
}

/// Archetype 15: Tricky expression edge cases — negative Euclidean `/` and `%`, match guards
/// with or-patterns, tuple destructuring, nested set/map comprehensions, shifts, and boundary
/// signed/unsigned bitvec arithmetic (`i8`/`u8`).
fn synth_edge_exprs(rng: &mut Rng) -> String {
    let lo = -rng.range(2, 4);
    let hi = rng.range(2, 4);
    let divisor = rng.range(2, 3);
    let inject_bug = rng.chance(25);
    let deadlock = rng.chance(40);

    let mut s = String::new();
    let _ = writeln!(s, "type Tag = | Zero | Small({lo}..={hi}) | Pair({lo}..={hi}, Bool)");
    let _ = writeln!(s, "struct State {{");
    let _ = writeln!(s, "    x: {lo}..={hi},");
    let _ = writeln!(s, "    tag: Tag,");
    let _ = writeln!(s, "    b: i8,");
    let _ = writeln!(s, "    seen: Set<{lo}..={hi}>,");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "fn pair_step(v: {lo}..={hi}) -> (Int, Int) {{");
    let _ = writeln!(s, "    let q = v / {divisor};");
    let _ = writeln!(s, "    let r = v % {divisor};");
    let _ = writeln!(s, "    (q, r)");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "impl State {{");
    let _ = writeln!(s, "    action init() -> State {{");
    let _ = writeln!(s, "        State {{ x: 0, tag: Zero, b: 0i8, seen: {{0}} }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action step_neg_mod(self) -> State {{");
    let _ = writeln!(s, "        let nx = one_of({lo}..={hi});");
    let _ = writeln!(s, "        let (q, r) = pair_step(nx);");
    let _ = writeln!(s, "        let next_tag = match self.tag {{");
    let _ = writeln!(s, "            Zero | Small(0) => Small(nx),");
    let _ = writeln!(s, "            Small(k) if k < 0 => Pair(k, r >= 0),");
    let _ = writeln!(s, "            Small(_) => Pair(nx, q <= nx),");
    let _ = writeln!(s, "            Pair(a, ok) if ok => Small(a),");
    let _ = writeln!(s, "            Pair(_, _) => Zero,");
    let _ = writeln!(s, "        }};");
    let _ = writeln!(
        s,
        "        let nb = if nx < 0 {{ self.b.saturating_sub(1i8) }} else {{ self.b.saturating_add(1i8) }};"
    );
    let _ = writeln!(s, "        Self {{ x: nx, tag: next_tag, b: nb, seen: self.seen | {{nx}} }}");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    action next(self) -> State {{");
    let _ = writeln!(s, "        self.step_neg_mod()");
    let _ = writeln!(s, "    }}");

    let _ = writeln!(s, "    fn div_mod_identity(self) -> Bool {{");
    let _ = writeln!(s, "        let (q, r) = pair_step(self.x);");
    if inject_bug {
        let _ = writeln!(s, "        q * {divisor} + r == self.x && self.x >= 0");
    } else {
        let _ = writeln!(
            s,
            "        q * {divisor} + r == self.x && r >= 0 && r < {divisor} && (self.x in self.seen)"
        );
    }
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "}}");

    let _ = writeln!(s, "model m {{");
    let _ = writeln!(s, "    init = State::init;");
    let _ = writeln!(s, "    next = State::next;");
    let _ = writeln!(s, "    invariants = [State::div_mod_identity];");
    let _ = writeln!(s, "    deadlock = {deadlock};");
    let _ = writeln!(s, "}}");
    s
}
