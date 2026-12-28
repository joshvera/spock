//! What a trace says of derived fields (F0012). A derived field isn't stored, so what an event
//! says of it goes into [`spock_ir::Event::derived`], a [`Seen`] of the state's observed type
//! ([`spock_ir::Derived`]), and the rest into `Event::state` as before.

use spock_ir::{Seen, Ty, Type, TypeDefKind, TypeId};
use spock_syntax::{Span, ast::PathStep};

use super::{At, Given, R, RawJson, TraceReader, fields_of};

impl TraceReader<'_> {
    /// The observed type of `ty`, if it holds derived fields.
    pub(super) fn observed(&self, ty: Ty) -> Option<Ty> {
        self.program.derived.as_ref()?.observed(ty)
    }

    /// Whether `name` is a derived field of the struct `id`.
    pub(super) fn is_derived(&self, id: TypeId, name: &str) -> bool {
        self.program.derived.as_ref().is_some_and(|d| d.of(id).any(|f| f.name == name))
    }

    /// [`Reader::put`], where the part at `steps` may be, or hold, derived fields: what
    /// `given` says of them goes into `obs`, the part's observed node.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn put_observed(
        &self,
        node: &mut Seen,
        obs: &mut Seen,
        ty: Ty,
        steps: &[PathStep],
        given: &Given,
        at: At,
        span: Span,
    ) -> R<()> {
        let Some(oty) = self.observed(ty) else {
            return self.put(node, ty, steps, given, at, span);
        };
        let program = self.program;
        let Some((step, rest)) = steps.split_first() else {
            // The whole part: its stored fields as before, and its derived ones observed.
            self.put(node, ty, steps, given, at, span)?;
            let seen = match given {
                Given::Json(j, s, path) => self
                    .derived_json(j, ty, path)
                    .map_err(|m| spock_syntax::Diagnostic::new(*s, m))?,
                Given::Expr(..) => Seen::Unknown,
            };
            return merge(obs, seen, at, span);
        };
        if let Seen::Is(_) = node {
            let message = "the trace gives this whole in the same state, so it can't give a part";
            return Err(at.error(span, message));
        }
        match (step, program.ty(ty), program.ty(oty)) {
            (PathStep::Field(name), Type::Def(id), Type::Def(oid)) => {
                let (TypeDefKind::Struct(fields), TypeDefKind::Struct(ofields)) =
                    (&program.def(*id).kind, &program.def(*oid).kind)
                else {
                    return self.put(node, ty, steps, given, at, span);
                };
                let j = ofields.iter().position(|f| f.name == name.text);
                match (fields.iter().position(|f| f.name == name.text), j) {
                    // A stored field that holds derived fields.
                    (Some(i), Some(j)) => {
                        let parts = fields_of(node, fields.len());
                        let oparts = fields_of(obs, ofields.len());
                        let fty = fields[i].ty;
                        self.put_observed(&mut parts[i], &mut oparts[j], fty, rest, given, at, span)
                    }
                    // A derived field.
                    (None, Some(j)) if self.is_derived(*id, &name.text) => {
                        let oparts = fields_of(obs, ofields.len());
                        self.put(&mut oparts[j], ofields[j].ty, rest, given, at, span)
                    }
                    _ => self.put(node, ty, steps, given, at, span),
                }
            }
            (PathStep::Index(key), Type::Map(k, v), Type::Map(..)) => {
                let (k, v) = (*k, *v);
                let key = self.value(&Given::Expr(key, at), k)?;
                let child = entry(node, &key);
                let ochild = entry(obs, &key);
                self.put_observed(child, ochild, v, rest, given, at, span)
            }
            (PathStep::Index(index), Type::Seq(item), Type::Seq(_)) => {
                let item = *item;
                let i = match &index.kind {
                    spock_syntax::ast::ExprKind::Int(i)
                        if (0..=i64::from(u32::MAX)).contains(i) =>
                    {
                        *i as u32
                    }
                    _ => return Err(at.error(index.span, "a sequence's position is a number")),
                };
                let child = item_of(node, i);
                let ochild = item_of(obs, i);
                self.put_observed(child, ochild, item, rest, given, at, span)
            }
            _ => self.put(node, ty, steps, given, at, span),
        }
    }

    /// What the JSON value `j`, a value of type `ty`, says of the derived fields it holds: a
    /// [`Seen`] of `ty`'s observed type.
    fn derived_json(&self, j: &RawJson, ty: Ty, path: &str) -> Result<Seen, String> {
        let Some(oty) = self.observed(ty) else { return Ok(Seen::Unknown) };
        let program = self.program;
        Ok(match (j, program.ty(ty), program.ty(oty)) {
            (RawJson::Object(object), Type::Def(id), Type::Def(oid)) => {
                let (TypeDefKind::Struct(fields), TypeDefKind::Struct(ofields)) =
                    (&program.def(*id).kind, &program.def(*oid).kind)
                else {
                    return Ok(Seen::Unknown);
                };
                let mut parts = vec![Seen::Unknown; ofields.len()];
                for (name, value) in object {
                    let Some(j) = ofields.iter().position(|f| f.name == *name) else { continue };
                    let inner = format!("{path}.{name}");
                    parts[j] = match fields.iter().find(|f| f.name == *name) {
                        Some(f) => self.derived_json(value, f.ty, &inner)?,
                        None => self.seen_json(value, ofields[j].ty, &inner, false)?,
                    };
                }
                Seen::Fields(parts)
            }
            (RawJson::Object(entries), Type::Map(k, v), _) => {
                let mut keys = Vec::new();
                for (key, value) in entries {
                    let key = self.key_literal(key, *k, path)?;
                    let inner = format!("{path}[{}]", key.show(program));
                    keys.push((key, self.derived_json(value, *v, &inner)?));
                }
                Seen::Keys(keys)
            }
            (RawJson::Array(pairs), Type::Map(k, v), _) => {
                let mut keys = Vec::new();
                for (i, pair) in pairs.iter().enumerate() {
                    let RawJson::Array(kv) = pair else { continue };
                    let [key, value] = kv.as_slice() else { continue };
                    let key = self.json_value(key, *k, &format!("{path}[{i}][0]"))?;
                    keys.push((key, self.derived_json(value, *v, &format!("{path}[{i}][1]"))?));
                }
                Seen::Keys(keys)
            }
            (RawJson::Array(items), Type::Seq(t), _) => {
                let mut out = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    out.push((i as u32, self.derived_json(item, *t, &format!("{path}[{i}]"))?));
                }
                Seen::Items(out)
            }
            _ => Seen::Unknown,
        })
    }
}

/// `seen` with every part that says nothing of a value left out: a key or a position that
/// only says it is there, which the state's own node says already.
pub(super) fn prune(seen: Seen) -> Seen {
    match seen {
        Seen::Unknown => Seen::Unknown,
        Seen::Is(v) => Seen::Is(v),
        Seen::Fields(parts) => {
            let parts: Vec<Seen> = parts.into_iter().map(prune).collect();
            if parts.iter().all(Seen::is_unknown) { Seen::Unknown } else { Seen::Fields(parts) }
        }
        Seen::Keys(keys) => {
            let keys: Vec<_> = keys
                .into_iter()
                .map(|(k, s)| (k, prune(s)))
                .filter(|(_, s)| !s.is_unknown())
                .collect();
            if keys.is_empty() { Seen::Unknown } else { Seen::Keys(keys) }
        }
        Seen::Items(items) => {
            let items: Vec<_> = items
                .into_iter()
                .map(|(i, s)| (i, prune(s)))
                .filter(|(_, s)| !s.is_unknown())
                .collect();
            if items.is_empty() { Seen::Unknown } else { Seen::Items(items) }
        }
    }
}

/// Puts `seen` in `node`, which may already say the same.
fn merge(node: &mut Seen, seen: Seen, at: At, span: Span) -> R<()> {
    match node {
        Seen::Unknown => {
            *node = seen;
            Ok(())
        }
        _ if seen.is_unknown() || *node == seen => Ok(()),
        _ => Err(at.error(span, "the trace says this twice in one state, differently")),
    }
}

/// The node of `key` in the map node `node`, added if it isn't there.
fn entry<'n>(node: &'n mut Seen, key: &spock_ir::Value) -> &'n mut Seen {
    if let Seen::Unknown = node {
        *node = Seen::Keys(Vec::new());
    }
    let Seen::Keys(keys) = node else { unreachable!("a map's node is its keys") };
    let i = match keys.iter().position(|(k, _)| k == key) {
        Some(i) => i,
        None => {
            keys.push((key.clone(), Seen::Unknown));
            keys.len() - 1
        }
    };
    &mut keys[i].1
}

/// The node of position `i` in the sequence node `node`, added if it isn't there.
fn item_of(node: &mut Seen, i: u32) -> &mut Seen {
    if let Seen::Unknown = node {
        *node = Seen::Items(Vec::new());
    }
    let Seen::Items(items) = node else { unreachable!("a sequence's node is its items") };
    let at = match items.iter().position(|(j, _)| *j == i) {
        Some(at) => at,
        None => {
            items.push((i, Seen::Unknown));
            items.len() - 1
        }
    };
    &mut items[at].1
}
