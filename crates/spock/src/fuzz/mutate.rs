//! AFL-style multi-stage mutation engine for `.spock` specs:
//! - Semantic & AST-aware single-step mutations (11 operators)
//! - AFL Havoc (stacked random mutations)
//! - AFL Crossover Splice (combines helpers/clauses from two corpus specs)
//! - Metamorphic semantics-preserving transforms (for exact-equivalence checking!)
//! - Parser/formatter/lowerer havoc (raw token & byte corruption to catch frontend panics)
//! - Line-level DDMIN delta shrinker for minimal reproducers

use super::Rng;

/// Applies 1..=3 stacked semantic mutations to a `.spock` spec.
pub fn mutate_spec(source: &str, rng: &mut Rng) -> String {
    let mut lines: Vec<String> = source.lines().map(ToOwned::to_owned).collect();
    if lines.is_empty() {
        return source.to_owned();
    }

    let n_mutations = rng.range(1, 3) as usize;
    for _ in 0..n_mutations {
        match rng.usize(12) {
            // 0: Toggle `deadlock = false;` <-> `deadlock = true;`
            0 => {
                for line in &mut lines {
                    if line.contains("deadlock = false;") {
                        *line = line.replace("deadlock = false;", "deadlock = true;");
                        break;
                    } else if line.contains("deadlock = true;") {
                        *line = line.replace("deadlock = true;", "deadlock = false;");
                        break;
                    }
                }
            }
            // 1: Drop one `require` line to induce real counterexamples and stress trace parity
            1 => {
                let req_indices: Vec<usize> = lines
                    .iter()
                    .enumerate()
                    .filter_map(|(i, l)| {
                        let t = l.trim();
                        if t.starts_with("require ") && !t.starts_with("require let ") {
                            Some(i)
                        } else {
                            None
                        }
                    })
                    .collect();
                if !req_indices.is_empty() {
                    let idx = *rng.pick(&req_indices);
                    lines[idx] = format!("// fuzz-dropped: {}", lines[idx]);
                }
            }
            // 2: Flip comparison / logical / set / bitvec operators
            2 => {
                let pairs = [
                    ("<=", "<"),
                    (">=", ">"),
                    ("==", "!="),
                    ("&&", "||"),
                    ("wrapping_add", "saturating_add"),
                    ("wrapping_sub", "saturating_sub"),
                    ("weakly_fair", "strongly_fair"),
                    ("strongly_fair", "weakly_fair"),
                ];
                let (from, to) = *rng.pick(&pairs);
                let cand: Vec<usize> = lines
                    .iter()
                    .enumerate()
                    .filter_map(|(i, l)| {
                        if l.contains(from) && !l.trim().starts_with("//") && !l.contains("==>") {
                            Some(i)
                        } else {
                            None
                        }
                    })
                    .collect();
                if !cand.is_empty() {
                    let idx = *rng.pick(&cand);
                    lines[idx] = lines[idx].replacen(from, to, 1);
                }
            }
            // 3: Remove `symmetry = [...]` or `view = ...`
            3 => {
                for line in &mut lines {
                    let t = line.trim();
                    if t.starts_with("symmetry =") || t.starts_with("view =") {
                        *line = format!("// fuzz-dropped: {line}");
                        break;
                    }
                }
            }
            // 4: Perturb a small `const X = N;` literal down by 1 (or up by 1 if small)
            4 => {
                for line in &mut lines {
                    let t = line.trim();
                    if t.starts_with("const ")
                        && let Some(eq) = line.find('=')
                        && let Some(semi) = line[eq..].find(';')
                    {
                        let val_str = line[eq + 1..eq + semi].trim();
                        if let Ok(n) = val_str.parse::<i64>() {
                            let new_n = if n >= 2 && rng.chance(70) {
                                n - 1
                            } else if n <= 4 {
                                n + 1
                            } else {
                                n
                            };
                            if new_n != n {
                                *line = format!("{} {new_n}{}", &line[..=eq], &line[eq + semi..]);
                                break;
                            }
                        }
                    }
                }
            }
            // 5: Flip `all ` <-> `exists ` quantifier
            5 => {
                let (from, to) =
                    if rng.chance(50) { ("all ", "exists ") } else { ("exists ", "all ") };
                let cand: Vec<usize> = lines
                    .iter()
                    .enumerate()
                    .filter_map(|(i, l)| {
                        if l.contains(from) && !l.trim().starts_with("//") { Some(i) } else { None }
                    })
                    .collect();
                if !cand.is_empty() {
                    let idx = *rng.pick(&cand);
                    lines[idx] = lines[idx].replacen(from, to, 1);
                }
            }
            // 6: Flip `always(` <-> `eventually(` in temporal properties
            6 => {
                let (from, to) = if rng.chance(50) {
                    ("always(", "eventually(")
                } else {
                    ("eventually(", "always(")
                };
                for line in &mut lines {
                    if line.contains(from) && !line.trim().starts_with("//") {
                        *line = line.replacen(from, to, 1);
                        break;
                    }
                }
            }
            // 7: Perturb a small integer literal inside an expression (`0`->`1`, `1`->`0`, `2`->`1`)
            7 => {
                let subs =
                    [(" + 1", " + 2"), (" - 1", " - 0"), (" == 0", " == 1"), (" > 0", " >= 0")];
                let (from, to) = *rng.pick(&subs);
                let cand: Vec<usize> = lines
                    .iter()
                    .enumerate()
                    .filter_map(|(i, l)| {
                        if l.contains(from) && !l.trim().starts_with("//") { Some(i) } else { None }
                    })
                    .collect();
                if !cand.is_empty() {
                    let idx = *rng.pick(&cand);
                    lines[idx] = lines[idx].replacen(from, to, 1);
                }
            }
            // 8: Drop `constraints =` or `step_constraints =` or `step_properties =`
            8 => {
                for line in &mut lines {
                    let t = line.trim();
                    if t.starts_with("constraints =")
                        || t.starts_with("step_constraints =")
                        || t.starts_with("step_properties =")
                    {
                        *line = format!("// fuzz-dropped: {line}");
                        break;
                    }
                }
            }
            // 9: Inject a harmless tautology `require true;` or duplicate an invariant check
            9 => {
                let cand: Vec<usize> = lines
                    .iter()
                    .enumerate()
                    .filter_map(
                        |(i, l)| {
                            if l.trim().starts_with("require ") { Some(i) } else { None }
                        },
                    )
                    .collect();
                if !cand.is_empty() {
                    let idx = *rng.pick(&cand);
                    lines.insert(idx, "        require true || false;".to_owned());
                }
            }
            // 10: Reverse the order of arms inside `any { a, b, ... }`
            10 => {
                for line in &mut lines {
                    if let Some(rewritten) = reverse_any_arms(line) {
                        *line = rewritten;
                        break;
                    }
                }
            }
            // 11: Mutate actor mailbox transport properties & fault injection settings
            _ => {
                let mb_flips = [
                    ("Ordered", "Selective"),
                    ("Selective", "Unordered"),
                    ("Unordered", "Ordered"),
                    ("RepeatsAllowed", "Deduplicated"),
                    ("Deduplicated", "RepeatsAllowed"),
                    ("Ephemeral", "Durable"),
                    ("Durable", "Ephemeral"),
                ];
                let (from, to) = *rng.pick(&mb_flips);
                let mut mutated = false;
                for line in &mut lines {
                    if line.trim().starts_with("mailbox =") && line.contains(from) {
                        *line = line.replacen(from, to, 1);
                        mutated = true;
                        break;
                    }
                }
                if !mutated {
                    for line in &mut lines {
                        if line.trim().starts_with("faults =") {
                            let new_fault = *rng.pick(&[
                                "    faults = [drop];",
                                "    faults = [duplicate];",
                                "    faults = [crash];",
                                "    faults = [drop, duplicate];",
                            ]);
                            *line = new_fault.to_owned();
                            break;
                        }
                    }
                }
            }
        }
    }

    lines.join("\n") + "\n"
}

/// AFL crossover splice: borrows a pure top-level `fn` or `model` clause line from `donor`
/// and splices it into `base` (preserving compilability whenever possible).
pub fn splice_specs(base: &str, donor: &str, rng: &mut Rng) -> String {
    let base_lines: Vec<String> = base.lines().map(ToOwned::to_owned).collect();
    // Try borrowing a pure standalone top-level `fn` block from `donor` if it doesn't collide.
    let donor_lines: Vec<&str> = donor.lines().collect();
    if rng.chance(50)
        && let Some(fn_block) = extract_standalone_fn(&donor_lines)
        && !base.contains(&fn_block)
    {
        return format!("{fn_block}\n{base}");
    }
    // Otherwise apply a mutation plus optional dead-field/comment splice.
    if !base_lines.is_empty() {
        let mutated = mutate_spec(base, rng);
        return mutated;
    }
    base_lines.join("\n")
}

fn extract_standalone_fn(lines: &[&str]) -> Option<String> {
    for (i, line) in lines.iter().enumerate() {
        if line.starts_with("fn ") && line.contains('{') {
            let mut depth = 0i32;
            let mut out = Vec::new();
            for &l in &lines[i..] {
                out.push(l);
                for ch in l.chars() {
                    if ch == '{' {
                        depth += 1;
                    } else if ch == '}' {
                        depth -= 1;
                    }
                }
                if depth <= 0 {
                    return Some(out.join("\n"));
                }
            }
        }
    }
    None
}

/// A spec rewritten by [`metamorphic_equivalent`].
pub struct Rewrite {
    pub source: String,
    /// Whether it changes the order of a state's successors, and so which of several violations at
    /// the same depth the search finds first.
    pub reorders: bool,
}

/// Semantics-preserving metamorphic transformation!
/// The transformed spec has the same states at the same depths, and the same violations. It must
/// report the same outcome too, unless it reorders successors: see [`Rewrite::reorders`].
/// Returns `None` if no transform applied cleanly to `source`.
pub fn metamorphic_equivalent(source: &str, rng: &mut Rng) -> Option<Rewrite> {
    let mut lines: Vec<String> = source.lines().map(ToOwned::to_owned).collect();
    let mut changed = false;
    let mut reorders = false;

    match rng.usize(6) {
        // 0: Reverse arms in `any { a, b, c }` -> `any { c, b, a }` (nondeterminism is commutative!)
        0 => {
            for line in &mut lines {
                if let Some(rev) = reverse_any_arms(line)
                    && rev != *line
                {
                    *line = rev;
                    changed = true;
                    reorders = true;
                    break;
                }
            }
        }
        // 1: Inject `require true;` before an existing `require` statement
        1 => {
            for (i, line) in lines.iter().enumerate() {
                if line.trim().starts_with("require ") && !line.trim().starts_with("require let ") {
                    let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
                    lines.insert(i, format!("{indent}require true;"));
                    changed = true;
                    break;
                }
            }
        }
        // 2: Wrap a single-line `fn ... -> Bool { <expr> }` body in `if true { <expr> } else { false }`
        2 => {
            for line in &mut lines {
                let t = line.trim();
                if t.starts_with("fn ")
                    && t.contains("-> Bool {")
                    && t.ends_with('}')
                    && let Some(open) = line.find("-> Bool {")
                    && let Some(close) = line.rfind('}')
                {
                    let body_start = open + "-> Bool {".len();
                    if body_start < close {
                        let body = line[body_start..close].trim();
                        if !body.is_empty() && !body.contains(';') {
                            *line = format!(
                                "{}if true {{ {body} }} else {{ false }} }}",
                                &line[..body_start]
                            );
                            changed = true;
                            break;
                        }
                    }
                }
            }
        }
        // 3: Double-negate a single-line `fn ... -> Bool { <expr> }` body (`!!(<expr>)`)
        3 => {
            for line in &mut lines {
                let t = line.trim();
                if t.starts_with("fn ")
                    && t.contains("-> Bool {")
                    && t.ends_with('}')
                    && let Some(open) = line.find("-> Bool {")
                    && let Some(close) = line.rfind('}')
                {
                    let body_start = open + "-> Bool {".len();
                    if body_start < close {
                        let body = line[body_start..close].trim();
                        if !body.is_empty() && !body.contains(';') {
                            *line = format!("{} !!({body}) }}", &line[..body_start]);
                            changed = true;
                            break;
                        }
                    }
                }
            }
        }
        // 4: Hoist `require C;` into `let __meta_c = C; require __meta_c;` (tests let hoisting + COI + GPU)
        4 => {
            for (i, line) in lines.iter().enumerate() {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix("require ")
                    && !rest.starts_with("let ")
                    && let Some(cond) = rest.strip_suffix(';')
                {
                    let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
                    lines[i] = format!("{indent}let __meta_c = {cond};");
                    lines.insert(i + 1, format!("{indent}require __meta_c;"));
                    changed = true;
                    break;
                }
            }
        }
        // 5: Prepend an unused constant + pure identity helper (tests symbol-table & COI invariance)
        _ => {
            if !source.contains("__FUZZ_UNUSED") {
                lines.insert(0, "fn __fuzz_id(x: Int) -> Int { x }".to_owned());
                lines.insert(0, "const __FUZZ_UNUSED: Int = 42;".to_owned());
                changed = true;
            }
        }
    }

    changed.then(|| Rewrite { source: lines.join("\n") + "\n", reorders })
}

fn reverse_any_arms(line: &str) -> Option<String> {
    let prefix_pos = line.find("any {")?;
    let body_start = prefix_pos + "any {".len();
    let rest = &line[body_start..];
    let body_end = rest.find('}')?;
    let body = rest[..body_end].trim();
    // Split on top-level commas (outside nested parens/braces).
    let mut arms = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, ch) in body.char_indices() {
        match ch {
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' => depth -= 1,
            ',' if depth == 0 => {
                let part = body[start..i].trim();
                if !part.is_empty() {
                    arms.push(part);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = body[start..].trim();
    if !tail.is_empty() {
        arms.push(tail);
    }
    if arms.len() < 2 {
        return None;
    }
    arms.reverse();
    Some(format!("{}any {{ {} }}{}", &line[..prefix_pos], arms.join(", "), &rest[body_end + 1..]))
}

/// AFL-style raw token/byte havoc for fuzzing `spock_syntax::parse`, `spock_syntax::format`,
/// and `spock_types::lower` against panics, infinite loops, and stack overflows.
pub fn parser_havoc(source: &str, rng: &mut Rng) -> String {
    const TOKENS: &[&str] = &[
        "struct ", "impl ", "action ", "model ", "fn ", "match ", "any ", "all ", "exists ",
        "choose ", "require ", "let ", "in ", "==> ", "..=", "->", "=>", "::", "&&", "||", "~>",
        "#ghost ", "u8", "f64", "Rational", "String", "Set<", "Map<", "Seq<", "Option<", "{", "}",
        "(", ")", "[", "]", ";", ",", "|", "&", "!", "0", "-1", "\"hi\"", "'🖖'",
    ];

    let mut bytes = source.as_bytes().to_vec();
    if bytes.is_empty() {
        return "struct S { x: Int }".to_owned();
    }
    let edits = rng.range(1, 5);
    for _ in 0..edits {
        match rng.usize(5) {
            // Delete a small slice
            0 if bytes.len() > 8 => {
                let pos = rng.usize(bytes.len() - 1);
                let len = rng.range(1, 16).min((bytes.len() - pos) as i64) as usize;
                bytes.drain(pos..pos + len);
            }
            // Insert a Spock token
            1 => {
                let pos = rng.usize(bytes.len());
                let tok = rng.pick(TOKENS).as_bytes();
                bytes.splice(pos..pos, tok.iter().copied());
            }
            // Duplicate a chunk
            2 if bytes.len() > 8 && bytes.len() < 8_192 => {
                let pos = rng.usize(bytes.len() - 4);
                let len = rng.range(2, 24).min((bytes.len() - pos) as i64) as usize;
                let chunk = bytes[pos..pos + len].to_vec();
                let dst = rng.usize(bytes.len());
                bytes.splice(dst..dst, chunk);
            }
            // Flip a byte into printable ASCII
            3 => {
                let pos = rng.usize(bytes.len());
                bytes[pos] = 0x20 + (rng.next_u64() % 95) as u8;
            }
            // Splice deep nesting stress (`((((...))))`)
            _ => {
                if bytes.len() < 8_192 {
                    let pos = rng.usize(bytes.len());
                    let depth = rng.range(4, 16) as usize;
                    let mut nest = Vec::with_capacity(depth * 2 + 1);
                    nest.extend(std::iter::repeat_n(b'(', depth));
                    nest.push(b'0');
                    nest.extend(std::iter::repeat_n(b')', depth));
                    bytes.splice(pos..pos, nest);
                }
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Line-level DDMIN delta shrinker: removes chunks and individual lines while `still_fails`
/// continues to return `true`.
pub fn delta_shrink<F>(source: &str, mut still_fails: F) -> String
where
    F: FnMut(&str) -> bool,
{
    let mut lines: Vec<String> = source.lines().map(ToOwned::to_owned).collect();
    if lines.len() <= 2 {
        return source.to_owned();
    }

    // Coarse chunk deletion (binary DDMIN).
    let mut granularity = 2usize;
    while lines.len() >= 2 && granularity <= lines.len() {
        let chunk_size = lines.len().div_ceil(granularity);
        let mut removed_any = false;
        let mut start = 0usize;
        while start < lines.len() {
            let end = (start + chunk_size).min(lines.len());
            if end - start == lines.len() {
                break;
            }
            let mut cand = Vec::with_capacity(lines.len() - (end - start));
            cand.extend_from_slice(&lines[..start]);
            cand.extend_from_slice(&lines[end..]);
            let text = cand.join("\n") + "\n";
            if still_fails(&text) {
                lines = cand;
                removed_any = true;
                granularity = granularity.saturating_sub(1).max(2);
                break;
            }
            start = end;
        }
        if !removed_any {
            if granularity >= lines.len() {
                break;
            }
            granularity = (granularity * 2).min(lines.len());
        }
    }

    // Fine single-line cleanup pass.
    let mut changed = true;
    while changed && lines.len() > 2 {
        changed = false;
        let mut i = 0;
        while i < lines.len() {
            let mut cand = lines.clone();
            cand.remove(i);
            let text = cand.join("\n") + "\n";
            if still_fails(&text) {
                lines = cand;
                changed = true;
            } else {
                i += 1;
            }
        }
    }

    lines.join("\n") + "\n"
}
