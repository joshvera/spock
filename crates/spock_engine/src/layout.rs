//! The state's layout in slots (RFD0004, slice 4).
//!
//! A state is an array of slots, one word each, and each field of the state struct has its
//! own. A field gets one slot for its value, unless it is a map whose key type is finite and
//! small: then it gets a slot for each value of the key type, in the type's order, holding
//! the map's value at that key, or `Word::ABSENT` where the map lacks it. Reading or updating
//! a key is then one load or one store, without searching the map or making a new one.
//!
//! Such a field can only hold a map whose keys are its key type's values. A state that would
//! hold another, with a key outside a range, is outside its types (RFD0001): the code keeps
//! that field's map whole while it builds the state, and the search reports the state.

use std::convert::Infallible;

use spock_ir::{ConstId, Program, Ty, Type, TypeDefKind, TypeId};

use crate::{
    code::Fields,
    order::int_of,
    rt::Heap,
    store::Store,
    word::{Tag, Word},
};

/// The most keys a map field may have and get a slot for each.
pub(crate) const MAX_KEYS: usize = 64;

/// Where a field of the state lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FieldLayout {
    /// The field's first slot.
    pub slot: u32,
    /// For a map with a slot per key, its keys: `Layout::domains[keys]`.
    pub keys: Option<u32>,
}

/// The keys of a map field with a slot per key.
pub(crate) struct Domain {
    /// Every value of the key type, in order: the key at index `i` has the field's slot `i`.
    pub keys: Vec<Word>,
    index: Index,
}

/// How a key's word gives its index.
enum Index {
    /// An integer: its distance from `lo`.
    Range {
        lo: i64,
    },
    /// An atom, or a constructor without a payload, of one type: its index.
    Named {
        tag: Tag,
        ty: u32,
    },
    Bool,
    /// A tuple: its components' indexes, the first the most significant, each with how many
    /// values its component has.
    Tuple(Vec<(Index, usize)>),
}

/// The state's layout: each field's slots.
#[derive(Default)]
pub(crate) struct Layout {
    pub fields: Vec<FieldLayout>,
    pub domains: Vec<Domain>,
    /// The slots in a state.
    pub slots: usize,
    /// The bit of each slot's field in `Fields`.
    owners: Vec<u8>,
}

impl Layout {
    /// The layout of `program`'s state, with `consts` the constants' values.
    pub(crate) fn new(program: &Program, heap: &mut Heap, consts: &[Word]) -> Layout {
        let mut layout = Layout::default();
        for (i, field) in program.state_fields().iter().enumerate() {
            let slot = layout.slots as u32;
            let keys = match program.ty(field.ty) {
                Type::Map(k, _) => domain(program, heap, consts, *k),
                _ => None,
            };
            match keys {
                Some(domain) => {
                    layout.slots += domain.keys.len();
                    layout
                        .fields
                        .push(FieldLayout { slot, keys: Some(layout.domains.len() as u32) });
                    layout.domains.push(domain);
                }
                None => {
                    layout.slots += 1;
                    layout.fields.push(FieldLayout { slot, keys: None });
                }
            }
            layout.owners.resize(layout.slots, Fields::of(i).0.trailing_zeros() as u8);
        }
        layout
    }

    /// The slots of field `field` in `state`.
    pub(crate) fn slots<'w>(&self, field: usize, state: &'w [Word]) -> &'w [Word] {
        let f = self.fields[field];
        &state[f.slot as usize..][..self.width(field)]
    }

    /// The fields whose slots differ between the states `a` and `b`.
    #[inline]
    pub(crate) fn changed(&self, a: &[Word], b: &[Word]) -> Fields {
        let slots = a.iter().zip(b).zip(&self.owners);
        Fields(slots.fold(0, |bits, ((x, y), owner)| bits | (u64::from(x != y) << owner)))
    }

    /// How many slots field `field` has.
    pub(crate) fn width(&self, field: usize) -> usize {
        self.fields[field].keys.map_or(1, |d| self.domains[d as usize].keys.len())
    }
}

/// How a key's index follows from its word alone, without the store: the keys machine code
/// finds slots for itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(target_family = "wasm", expect(dead_code, reason = "only machine code uses it"))]
pub(crate) enum Immediate {
    /// A small integer: its distance from `lo`.
    Range { lo: i64 },
    /// An atom, or a constructor without a payload, of one type: the word's high 32 bits are
    /// `high`, and its low 32 its index.
    Named { high: u64 },
    /// All tuple keys were interned in slot order at this exact stride.
    Stride { first: u64, step: u64 },
    /// A boolean: `true` is 1.
    Bool,
}

impl Domain {
    /// How the index of a key follows from its word, if it does without the store.
    #[cfg_attr(target_family = "wasm", expect(dead_code, reason = "only machine code uses it"))]
    pub(crate) fn immediate(&self) -> Option<Immediate> {
        match self.index {
            Index::Range { lo } => Some(Immediate::Range { lo }),
            Index::Named { tag, ty } => {
                Some(Immediate::Named { high: (tag as u64) << 24 | u64::from(ty) })
            }
            Index::Bool => Some(Immediate::Bool),
            Index::Tuple(_) => {
                // Inspect the actual words, not an assumed interning order.
                // At most MAX_KEYS, and only at native compilation time.
                let first = self.keys.first()?.raw();
                let step = self.keys.get(1)?.raw().checked_sub(first)?;
                if step == 0
                    || !self
                        .keys
                        .windows(2)
                        .all(|a| a[1].raw().checked_sub(a[0].raw()) == Some(step))
                {
                    return None;
                }
                Some(Immediate::Stride { first, step })
            }
        }
    }

    /// The index of `key` among the keys, if it is one of the key type's values.
    #[inline]
    pub(crate) fn index(&self, store: &Store, key: Word) -> Option<usize> {
        let i = match self.index {
            // Compare the full-width `u64` offset against `self.keys.len()` before narrowing
            // to `usize`, so `wasm32` does not truncate `lo + (1 << 32)` to `0`.
            Index::Range { lo } => {
                let n = key.as_small()?;
                if n < lo {
                    return None;
                }
                let off = n.wrapping_sub(lo) as u64;
                return (off < self.keys.len() as u64).then_some(off as usize);
            }
            _ => self.index.of(store, key)?,
        };
        (i < self.keys.len()).then_some(i)
    }

    /// The map that slots `slots` hold (stack-buffered: `slots.len() <= MAX_KEYS`, zero heap alloc).
    pub(crate) fn map(&self, heap: &mut Heap, slots: &[Word]) -> Word {
        debug_assert!(slots.len() <= MAX_KEYS);
        let mut buf = [std::mem::MaybeUninit::<Word>::uninit(); 2 * MAX_KEYS];
        let mut len = 0usize;
        for (&k, &v) in self.keys.iter().zip(slots) {
            if v != Word::ABSENT {
                buf[len].write(k);
                buf[len + 1].write(v);
                len += 2;
            }
        }
        // SAFETY: `buf[..len]` was initialized in the loop above (`len <= 2 * slots.len() <= 2 * MAX_KEYS`).
        let init = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<Word>(), len) };
        // The keys are in the key type's order, which is spock's order on its values.
        heap.map_sorted(init)
    }

    /// Lays `map` out in `slots`, or returns false if one of its keys isn't one of the key
    /// type's values.
    pub(crate) fn spread(&self, store: &Store, map: Word, slots: &mut [Word]) -> bool {
        slots.fill(Word::ABSENT);
        for [k, v] in store.words(map).as_chunks::<2>().0 {
            match self.index(store, *k) {
                Some(i) => slots[i] = *v,
                None => return false,
            }
        }
        true
    }
}

impl Index {
    #[inline]
    fn of(&self, store: &Store, key: Word) -> Option<usize> {
        match self {
            Index::Range { lo } => usize::try_from(key.as_small()?.checked_sub(*lo)?).ok(),
            Index::Named { tag, ty } => {
                (key.tag() == *tag && key.type_id() == *ty).then_some(key.index() as usize)
            }
            Index::Bool => Some(usize::from(key == Word::TRUE)),
            Index::Tuple(parts) => {
                let mut i = 0;
                for ((part, n), w) in parts.iter().zip(store.words(key)) {
                    let j = part.of(store, *w)?;
                    if j >= *n {
                        return None;
                    }
                    i = i * n + j;
                }
                Some(i)
            }
        }
    }
}

/// A key type whose values each get a slot: it is finite, has at most `MAX_KEYS` values, and a
/// value's word gives its index. The one rule for which map fields have a slot per key, for the
/// layout and for the footprints (`crate::footprint`), which must number the slots alike.
#[derive(Debug)]
pub(crate) enum KeyType {
    /// Every integer in it is small ([`Word::small`]): a larger one's word is a store entry.
    Range {
        lo: i64,
        hi: i64,
    },
    Bool,
    Atoms {
        ty: TypeId,
        n: u32,
    },
    /// A variant whose constructors have no payload.
    Ctors {
        ty: TypeId,
        n: u32,
    },
    Tuple(Vec<KeyType>),
}

impl KeyType {
    /// What `ty` is, if its values get a slot each. `int` evaluates an integer constant.
    pub(crate) fn of<E>(
        program: &Program,
        ty: Ty,
        int: &mut dyn FnMut(ConstId) -> Result<i64, E>,
    ) -> Result<Option<KeyType>, E> {
        let key = match program.ty(ty) {
            Type::Range { lo, hi } => {
                let (lo, hi) = (int(*lo)?, int(*hi)?);
                let small = |n| Word::small(n).is_some();
                (small(lo) && small(hi)).then_some(KeyType::Range { lo, hi })
            }
            Type::Bool => Some(KeyType::Bool),
            Type::Def(id) => match &program.def(*id).kind {
                TypeDefKind::Atoms(atoms) => {
                    u32::try_from(atoms.len()).ok().map(|n| KeyType::Atoms { ty: *id, n })
                }
                TypeDefKind::Variant(ctors) if ctors.iter().all(|c| c.fields.is_empty()) => {
                    u32::try_from(ctors.len()).ok().map(|n| KeyType::Ctors { ty: *id, n })
                }
                _ => None,
            },
            Type::Tuple(items) => {
                let mut parts = Vec::with_capacity(items.len());
                for item in items {
                    let Some(part) = KeyType::of(program, *item, int)? else { return Ok(None) };
                    parts.push(part);
                }
                Some(KeyType::Tuple(parts))
            }
            _ => None,
        };
        Ok(key.filter(|key| key.len().is_some_and(|n| (1..=MAX_KEYS).contains(&n))))
    }

    /// How many values it has, unless they are too many to count.
    fn len(&self) -> Option<usize> {
        match self {
            KeyType::Range { lo, hi } if lo > hi => Some(0),
            KeyType::Range { lo, hi } => usize::try_from(hi.abs_diff(*lo)).ok()?.checked_add(1),
            KeyType::Bool => Some(2),
            KeyType::Atoms { n, .. } | KeyType::Ctors { n, .. } => usize::try_from(*n).ok(),
            KeyType::Tuple(parts) => {
                parts.iter().try_fold(1usize, |n, part| n.checked_mul(part.len()?))
            }
        }
    }

    /// Its values in spock's order, each made by `atom`, and a tuple's by `tuple`.
    pub(crate) fn values<V: Clone>(
        &self,
        atom: &mut dyn FnMut(Key) -> V,
        tuple: &mut dyn FnMut(Vec<V>) -> V,
    ) -> Vec<V> {
        match self {
            KeyType::Range { lo, hi } => (*lo..=*hi).map(|n| atom(Key::Int(n))).collect(),
            KeyType::Bool => vec![atom(Key::Bool(false)), atom(Key::Bool(true))],
            KeyType::Atoms { ty, n } => (0..*n).map(|i| atom(Key::Atom(*ty, i))).collect(),
            KeyType::Ctors { ty, n } => (0..*n).map(|i| atom(Key::Ctor(*ty, i))).collect(),
            KeyType::Tuple(parts) => {
                // Every combination, the first component varying slowest: spock's order on tuples.
                let mut rows = vec![Vec::new()];
                for part in parts {
                    let column = part.values(atom, tuple);
                    let extend = |row: &Vec<V>| -> Vec<Vec<V>> {
                        column.iter().map(|v| row.iter().chain([v]).cloned().collect()).collect()
                    };
                    rows = rows.iter().flat_map(extend).collect();
                }
                rows.into_iter().map(tuple).collect()
            }
        }
    }

    fn index(&self) -> Index {
        match self {
            KeyType::Range { lo, .. } => Index::Range { lo: *lo },
            KeyType::Bool => Index::Bool,
            KeyType::Atoms { ty, .. } => Index::Named { tag: Tag::Atom, ty: ty.0 },
            KeyType::Ctors { ty, .. } => Index::Named { tag: Tag::Ctor, ty: ty.0 },
            KeyType::Tuple(parts) => {
                // The whole has at most `MAX_KEYS` values, so each part's can be counted.
                Index::Tuple(parts.iter().map(|p| (p.index(), p.len().unwrap_or(0))).collect())
            }
        }
    }
}

/// A key that isn't a tuple.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Key {
    Int(i64),
    Bool(bool),
    Atom(TypeId, u32),
    Ctor(TypeId, u32),
}

/// The slots of a map field with keys of type `ty`, if it has one for each.
fn domain(program: &Program, heap: &mut Heap, consts: &[Word], ty: Ty) -> Option<Domain> {
    let store = heap.store;
    let int = &mut |c: ConstId| Ok::<_, Infallible>(int_of(store, consts[c.index()]));
    let Ok(key) = KeyType::of(program, ty, int);
    let key = key?;
    let mut atom = |key| match key {
        // `KeyType::of` lets only small integers in, whose words these are.
        Key::Int(n) => Word::small(n),
        Key::Bool(b) => Some(Word::bool(b)),
        Key::Atom(ty, i) => Some(Word::atom(ty.0, i)),
        Key::Ctor(ty, i) => Some(Word::ctor(ty.0, i)),
    };
    let mut tuple = |row: Vec<Option<Word>>| {
        let row: Vec<Word> = row.into_iter().collect::<Option<_>>()?;
        Some(heap.tuple(&row))
    };
    let keys = key.values(&mut atom, &mut tuple).into_iter().collect::<Option<_>>()?;
    Some(Domain { keys, index: key.index() })
}
