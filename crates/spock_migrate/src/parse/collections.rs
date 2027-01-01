//! Resolve collection operator ownership before merging modules loses visibility.

use super::{ModuleLoader, is_stdlib_module};
use crate::ast::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

// Only the collection operators dispatched specially by the importer. An
// unqualified declaration must not replace one already in scope through EXTENDS
// or an unaliased INSTANCE. In particular TLC does not re-export Sequences.
pub(crate) fn collection_owner(name: &str) -> Option<&'static str> {
    Some(match name {
        "Tail" | "Append" | "SubSeq" | "Head" | "Len" | "SelectSeq" | "Seq" => "Sequences",
        "SetToBag" | "BagToSet" | "BagIn" | "CopiesIn" => "Bags",
        "BagAdd" | "BagRemove" => "BagsExt",
        "Cardinality" => "FiniteSets",
        "Last"
        | "Front"
        | "Cons"
        | "Snoc"
        | "InsertAt"
        | "Reverse"
        | "Contains"
        | "SelectInSeq"
        | "SelectLastInSeq"
        | "IsSuffix"
        | "ToSet"
        | "IsPrefix"
        | "IsStrictPrefix"
        | "BoundedSeq"
        | "LongestCommonPrefix" => "SequencesExt",
        "Range" => "Functions",
        "Transpose" | "IsTreeWithRoot" => "Graphs",
        _ => return None,
    })
}

pub(super) fn check_collection_bindings(
    module: &TlaModule,
    imports: &HashSet<&str>,
) -> Result<(), String> {
    fn check_name(name: &str, imports: &HashSet<&str>) -> Result<(), String> {
        if let Some(owner) = collection_owner(name)
            && imports.contains(owner)
        {
            return Err(format!("{name} is already defined by {owner}"));
        }
        Ok(())
    }
    fn check_def(def: &OpDef, imports: &HashSet<&str>) -> Result<(), String> {
        check_name(&def.name, imports)?;
        for param in &def.params {
            check_name(&param.name, imports)?;
        }
        check_expr(&def.body, imports)
    }
    fn check_expr(expr: &Expr, imports: &HashSet<&str>) -> Result<(), String> {
        if let ExprKind::Let { defs, body } = &expr.kind {
            for def in defs {
                check_def(def, imports)?;
            }
            return check_expr(body, imports);
        }
        match &expr.kind {
            ExprKind::Quant { bounds, .. }
            | ExprKind::SetMap { bounds, .. }
            | ExprKind::FuncLit { bounds, .. } => {
                for pat in bounds.iter().flat_map(|b| &b.pats) {
                    for name in pat.names() {
                        check_name(name, imports)?;
                    }
                }
            }
            ExprKind::SetFilter { bound, .. } => {
                for pat in &bound.pats {
                    for name in pat.names() {
                        check_name(name, imports)?;
                    }
                }
            }
            ExprKind::Choose { pat, .. } => {
                for name in pat.names() {
                    check_name(name, imports)?;
                }
            }
            ExprKind::UnboundedQuant { vars, .. }
            | ExprKind::TemporalQuant { vars, .. }
            | ExprKind::Lambda { params: vars, .. } => {
                for name in vars {
                    check_name(name, imports)?;
                }
            }
            _ => {}
        }
        let mut result = Ok(());
        visit_expr_children(expr, &mut |child| {
            if result.is_ok() {
                result = check_expr(child, imports);
            }
        });
        result
    }
    for name in module.variables.iter().chain(module.constants.iter().map(|c| &c.name)) {
        check_name(name, imports)?;
    }
    for def in &module.defs {
        check_def(def, imports)?;
    }
    for assumption in &module.assumes {
        check_expr(&assumption.expr, imports)?;
    }
    Ok(())
}

struct CollectionScope {
    visible: BTreeSet<String>,
    builtins: HashSet<String>,
}

// A hyphen cannot occur in a TLA+ identifier. Use the qualified module ID,
// not a graph-local index that restarts for every WITH expansion.
fn qualify_collections(module: &mut TlaModule, bindings: &HashMap<String, Expr>) {
    if bindings.is_empty() {
        return;
    }
    for def in &mut module.defs {
        if let Some(Expr { kind: ExprKind::Ident(name), .. }) = bindings.get(&def.name) {
            def.name = name.clone();
        }
        let mut local = bindings.clone();
        for param in &def.params {
            local.remove(&param.name);
        }
        def.body = crate::action::subst_expr(&def.body, &local);
    }
    for assumption in &mut module.assumes {
        assumption.expr = crate::action::subst_expr(&assumption.expr, bindings);
    }
    for inst in &mut module.instances {
        for (_, value) in &mut inst.substitutions {
            *value = crate::action::subst_expr(value, bindings);
        }
    }
}

impl ModuleLoader {
    pub(super) fn resolve_import_scopes(
        &mut self,
        root: &str,
        seen: HashSet<String>,
    ) -> Result<(), String> {
        // Resolve each module in its own scope before any graph is flattened.
        // A LOCAL INSTANCE makes its target's public names visible here only.
        let scopes: BTreeMap<_, _> = seen
            .iter()
            .map(|id| Ok((id.clone(), self.check_imports(id)?)))
            .collect::<Result<_, String>>()?;
        self.private_builtins = scopes
            .values()
            .flat_map(|s| s.builtins.difference(&scopes[root].builtins))
            .cloned()
            .collect();
        self.resolve_collections(root, &scopes)
    }

    // Expanding an alias substitutes its public names throughout its entire
    // dependency graph, including definitions with their own private imports.
    fn nested_builtin(
        &self,
        root: &str,
        owner: &str,
        scopes: &BTreeMap<String, CollectionScope>,
    ) -> Result<bool, String> {
        let mut todo = vec![root.to_owned()];
        let mut seen = HashSet::new();
        while let Some(id) = todo.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            if scopes[&id].builtins.contains(owner) {
                return Ok(true);
            }
            todo.extend(self.dependencies(&id)?.into_iter().filter(|dep| !is_stdlib_module(dep)));
        }
        Ok(false)
    }

    fn resolve_collections(
        &mut self,
        root: &str,
        scopes: &BTreeMap<String, CollectionScope>,
    ) -> Result<(), String> {
        // Aliases already namespace their public definitions. Follow only
        // unqualified edges here, including private ones across multiple hops.
        let mut flattened = HashSet::new();
        let mut todo = vec![root];
        while let Some(id) = todo.pop() {
            if flattened.insert(id) {
                todo.extend(scopes[id].visible.iter().map(String::as_str));
            }
        }
        let mut renames = BTreeMap::new();
        for (id, scope) in scopes {
            let mut bindings = HashMap::new();
            for source in &scope.visible {
                for def in &self.get(source)?.defs {
                    let Some(owner) = collection_owner(&def.name) else { continue };
                    if def.is_local && source != id {
                        continue;
                    }
                    if !def.is_local && !flattened.contains(source.as_str()) {
                        if self.nested_builtin(id, owner, scopes)? {
                            return Err(format!(
                                "cannot expand {} in {id} across private {owner} imports",
                                def.name
                            ));
                        }
                        continue;
                    }
                    let name = if source != root
                        && (def.is_local || !scopes[root].visible.contains(source))
                    {
                        format!("Local-{source}-{}", def.name)
                    } else if scopes.values().any(|s| s.builtins.contains(owner)) {
                        // Another module privately uses the builtin. Keep its
                        // spelling intact and qualify the outer operator instead.
                        if source != root {
                            return Err(format!(
                                "cannot flatten {} across private {owner} imports",
                                def.name
                            ));
                        }
                        format!("Scoped-{}", def.name)
                    } else {
                        continue;
                    };
                    if bindings
                        .insert(def.name.clone(), Expr::new(ExprKind::Ident(name), def.span))
                        .is_some()
                    {
                        return Err(format!("ambiguous private import of {}", def.name));
                    }
                }
            }
            renames.insert(id, bindings);
        }
        for (id, bindings) in renames {
            if let Some(module) = self.modules.get_mut(id) {
                qualify_collections(module, &bindings);
            }
        }
        Ok(())
    }

    fn check_imports(&self, root: &str) -> Result<CollectionScope, String> {
        let mut imports = HashSet::new();
        let mut seen = HashSet::new();
        let mut todo = vec![root];
        while let Some(id) = todo.pop() {
            if !seen.insert(id) {
                continue;
            }
            if is_stdlib_module(id) {
                imports.insert(id);
                continue;
            }
            let module = self.get(id)?;
            todo.extend(module.extends.iter().map(String::as_str));
            todo.extend(
                module
                    .instances
                    .iter()
                    .filter(|i| i.alias.is_none() && (!i.is_local || id == root))
                    .map(|i| i.module.as_str()),
            );
        }
        if imports.contains("Graphs") {
            imports.insert("SequencesExt");
        }
        if imports.contains("SequencesExt") {
            imports.extend(["Sequences", "Bags", "FiniteSetsExt"]);
        }
        if imports.contains("FiniteSetsExt") {
            imports.extend(["FiniteSets", "Functions"]);
        }
        // SANY can warn and select one of two public exports. Flattening
        // loses this precedence, so refuse rather than picking the user body.
        let visible: BTreeSet<_> =
            seen.into_iter().filter(|id| !is_stdlib_module(id)).map(str::to_owned).collect();
        for id in &visible {
            if id == root {
                continue;
            }
            for def in &self.get(id)?.defs {
                if !def.is_local
                    && let Some(owner) = collection_owner(&def.name)
                    && imports.contains(owner)
                {
                    return Err(format!("ambiguous import of {} from {id} and {owner}", def.name));
                }
            }
        }
        // CommunityModules BagsExt uses LOCAL INSTANCE Bags. Its clients
        // can declare BagIn themselves but cannot use Bags implicitly.
        if imports.contains("BagsExt") && !imports.contains("Bags") {
            let module = self.get(root)?;
            let mut refs = HashSet::new();
            for def in &module.defs {
                let mut names = HashSet::new();
                crate::action::free_idents(&def.body, &mut names);
                for param in &def.params {
                    names.remove(&param.name);
                }
                refs.extend(names);
            }
            for assumption in &module.assumes {
                crate::action::free_idents(&assumption.expr, &mut refs);
            }
            for id in &visible {
                let source = self.get(id)?;
                for def in &source.defs {
                    if !def.is_local || id == root {
                        refs.remove(&def.name);
                    }
                }
                for c in &source.constants {
                    refs.remove(&c.name);
                }
                for v in &source.variables {
                    refs.remove(v);
                }
            }
            if let Some(name) = refs.iter().find(|n| collection_owner(n) == Some("Bags")) {
                return Err(format!("BagsExt does not export {name} from Bags"));
            }
        }
        check_collection_bindings(self.get(root)?, &imports)?;
        Ok(CollectionScope { visible, builtins: imports.into_iter().map(str::to_owned).collect() })
    }
}

fn visit_expr_children(expr: &Expr, f: &mut impl FnMut(&Expr)) {
    match &expr.kind {
        ExprKind::Bool(_)
        | ExprKind::Int(_)
        | ExprKind::Str(_)
        | ExprKind::NatSet
        | ExprKind::IntSet
        | ExprKind::BoolSet
        | ExprKind::StrSet
        | ExprKind::Ident(_)
        | ExprKind::PrevFuncVal
        | ExprKind::Unsupported(_) => {}
        ExprKind::Apply { callee, args } => {
            f(callee);
            for a in args {
                f(a);
            }
        }
        ExprKind::ModuleRef { op, .. } => f(op),
        ExprKind::Prefix(_, e) | ExprKind::Postfix(_, e) | ExprKind::FieldAccess(e, _) => f(e),
        ExprKind::Infix(_, a, b)
        | ExprKind::FuncSet { domain: a, codomain: b }
        | ExprKind::Fairness { vars: a, action: b, .. }
        | ExprKind::Stutter { action: a, vars: b, .. } => {
            f(a);
            f(b);
        }
        ExprKind::ConjList(xs)
        | ExprKind::DisjList(xs)
        | ExprKind::SetLit(xs)
        | ExprKind::TupleLit(xs) => {
            for x in xs {
                f(x);
            }
        }
        ExprKind::Quant { bounds, body, .. } | ExprKind::FuncLit { bounds, body } => {
            for b in bounds {
                f(&b.domain);
            }
            f(body);
        }
        ExprKind::UnboundedQuant { body, .. }
        | ExprKind::TemporalQuant { body, .. }
        | ExprKind::Lambda { body, .. } => f(body),
        ExprKind::Choose { domain, body, .. } => {
            if let Some(d) = domain {
                f(d);
            }
            f(body);
        }
        ExprKind::If { cond, then_br, else_br } => {
            f(cond);
            f(then_br);
            f(else_br);
        }
        ExprKind::Case { arms, other } => {
            for (g, v) in arms {
                f(g);
                f(v);
            }
            if let Some(o) = other {
                f(o);
            }
        }
        ExprKind::Let { defs, body } => {
            for d in defs {
                f(&d.body);
            }
            f(body);
        }
        ExprKind::SetFilter { bound, filter } => {
            f(&bound.domain);
            f(filter);
        }
        ExprKind::SetMap { expr: e, bounds } => {
            for b in bounds {
                f(&b.domain);
            }
            f(e);
        }
        ExprKind::FuncApply { base, args } => {
            f(base);
            for a in args {
                f(a);
            }
        }
        ExprKind::RecordLit(fs) | ExprKind::RecordSet(fs) => {
            for (_, v) in fs {
                f(v);
            }
        }
        ExprKind::Except { base, updates } => {
            f(base);
            for u in updates {
                for step in &u.path {
                    if let ExceptStep::Index(idxs) = step {
                        for i in idxs {
                            f(i);
                        }
                    }
                }
                f(&u.value);
            }
        }
    }
}
