//! Explanations of names the language defines. A name is explained only when the syntax
//! puts it in that role: a type name is not treated as a value, and a value is not given a
//! type because of how it is spelled.

/// A builtin type, when the syntax says the name is a type.
pub fn builtin_type(name: &str) -> Option<&'static str> {
    Some(match name {
        "Bool" => "True or false.",
        "Int" => {
            "A 64-bit signed integer. Overflow is an error when checking. Proofs and symbolic \
             checking reason about every integer."
        }
        "Nat" => {
            "A natural number: 0, 1, 2, and so on, never negative. Proofs reason about every \
             one; checking holds it in 64 bits, and a larger value is an overflow."
        }
        "Set" => "A finite set. `Set<T>` needs the element type.",
        "Map" => "A finite map from keys to values. `Map<K, V>` needs both types.",
        "Seq" => "A finite sequence, indexed from 0. `Seq<T>` needs the element type.",
        "Option" => "`None`, or `Some` of a value. `Option<T>` needs the value's type.",
        "Temporal" => "A temporal formula. A function that returns `Temporal` is a property.",
        "Fairness" => "A fairness condition, built with `weakly_fair` or `strongly_fair`.",
        "Self" => "The type of the enclosing `impl`.",
        "i8" | "i16" | "i32" | "i64" => {
            "A signed fixed-width integer. Arithmetic checks overflow, there is no implicit \
             widening, and a conversion such as `to_int` is written out."
        }
        "u8" | "u16" | "u32" | "u64" => {
            "An unsigned fixed-width integer. Arithmetic checks overflow, there is no implicit \
             widening, and a conversion such as `to_int` is written out."
        }
        _ => return None,
    })
}

/// A builtin call, when the syntax says the name is being called.
pub fn builtin_call(name: &str) -> Option<&'static str> {
    Some(match name {
        "always" => "A temporal formula that holds at every state, TLA+'s `[]`.",
        "eventually" => "A temporal formula that holds at some later state, TLA+'s `<>`.",
        "leads_to" => "If the first predicate holds, the second holds then or later.",
        "weakly_fair" => "Weak fairness of an action: it cannot stay enabled forever unused.",
        "strongly_fair" => {
            "Strong fairness of an action: if it is enabled infinitely often, it is taken."
        }
        "enabled" => "Whether an action has a successor from this state.",
        "steps_to" => "Whether a state is a successor of an action call.",
        "maps" => {
            "Every map whose keys are exactly the first set and whose values are in the second."
        }
        "one_of" => {
            "One element of a set, chosen as a step. In a value, it is not a pure expression."
        }
        "possibly" => "A branching formula: some execution can make the predicate hold.",
        "possibly_fair" => "Some fair execution can make the predicate hold.",
        "inevitably" => "Every execution makes the predicate hold.",
        "within" => "A temporal bound, counted in changes of the user state.",
        "once" => "The predicate held at some earlier state.",
        "historically" => "The predicate held at every earlier state.",
        "previously" => "The predicate held at the previous state.",
        "weak_previously" => "There is no previous state, or the predicate held there.",
        "prev_distinct" => "The previous state that differed, if there was one.",
        "since" => "The second predicate held, and the first has held since.",
        "almost_surely" => "The predicate holds with probability 1.",
        _ => return None,
    })
}

/// A method the language defines on a built-in type. This describes the method, not the
/// receiver: the receiver's type comes from the compiler when a model or a library lowered.
pub fn builtin_method(name: &str) -> Option<&'static str> {
    Some(match name {
        "len" => "The number of elements of a set or sequence, or keys of a map.",
        "is_empty" => "Whether a set, sequence or map has no elements.",
        "subsets" => "The set of every subset.",
        "flatten" => "The union of a set of sets.",
        "min" => "The least element of a set of integers. An error if the set is empty.",
        "max" => "The greatest element of a set of integers. An error if the set is empty.",
        "keys" => "The keys of a map, as a set.",
        "contains_key" => "Whether a map has a key.",
        "remove" => "The map without a key, or the same map if the key is absent.",
        "update" => "A map with a key added or replaced, or a sequence with one element replaced.",
        "push" => "The sequence with a value appended.",
        "head" => "The first element of a sequence. An error if it is empty.",
        "tail" => "The sequence without its first element. An error if it is empty.",
        "slice" => "The elements from the first index up to, not including, the second.",
        "elements" => "The set of elements of a sequence.",
        "to_nat" => "The same integer as a `Nat`. An error if it is negative.",
        "to_int" => "The fixed-width integer as an `Int`. An error if it does not fit.",
        _ if name.starts_with("to_i") || name.starts_with("to_u") => {
            "A checked conversion to another fixed-width integer."
        }
        _ if name.starts_with("wrapping_") => {
            "The operation modulo the width, without an overflow error."
        }
        _ if name.starts_with("saturating_") => "The operation clamped to the type's bounds.",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explains_all_builtin_types_calls_and_methods() {
        for ty in [
            "Bool", "Int", "Nat", "Set", "Map", "Seq", "Option", "Temporal", "Fairness", "Self",
            "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64",
        ] {
            assert!(builtin_type(ty).is_some(), "missing builtin_type({ty})");
        }
        assert!(builtin_type("NotAType").is_none());

        for call in [
            "always",
            "eventually",
            "leads_to",
            "weakly_fair",
            "strongly_fair",
            "enabled",
            "steps_to",
            "maps",
            "one_of",
            "possibly",
            "possibly_fair",
            "inevitably",
            "within",
            "once",
            "historically",
            "previously",
            "weak_previously",
            "prev_distinct",
            "since",
            "almost_surely",
        ] {
            assert!(builtin_call(call).is_some(), "missing builtin_call({call})");
        }
        assert!(builtin_call("not_a_call").is_none());

        for method in [
            "len",
            "is_empty",
            "subsets",
            "flatten",
            "min",
            "max",
            "keys",
            "contains_key",
            "remove",
            "update",
            "push",
            "head",
            "tail",
            "slice",
            "elements",
            "to_nat",
            "to_int",
            "to_u8",
            "to_i32",
            "wrapping_add",
            "saturating_sub",
        ] {
            assert!(builtin_method(method).is_some(), "missing builtin_method({method})");
        }
        assert!(builtin_method("not_a_method").is_none());
    }
}
