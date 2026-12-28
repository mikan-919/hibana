//! 全モジュールの宣言収集と `use` インポート表構築。

use super::{CtorRef, LowerCtx, ModuleExports, ModuleImportScope, TypeDefRef, push_unique_by};
use crate::loader::LoadedModule;
use crate::{HirEnumId, HirFnId, HirStructId, ModuleId, TraitId, TypeAliasId};
use hibana_span::R;
use hibana_syntax::{Expr, ExprKind, Item, StructDecl, TypeExpr, TypeExprKind, UseSelection};
use std::collections::{HashMap, HashSet};

impl LowerCtx {
    pub(crate) fn collect_all_declarations(&mut self, modules: &[LoadedModule]) -> R<()> {
        let mut next_alias = 0u32;
        let mut next_struct = 0u32;
        let mut next_enum = 0u32;
        let mut next_trait = 4u32; // 0: Console, 1: Async, 2: Fail<E>, 3: Stderr
        let mut next_fn = 0u32;
        let mut sql_shared_structs: HashMap<(String, String), HirStructId> = HashMap::new();

        for m in modules {
            let mut exp = ModuleExports::default();
            for item in &m.ast.items {
                match item {
                    Item::TypeAlias(d) => {
                        if exp.types.contains_key(&d.name) {
                            return self.err(format!("型 {} が重複しています", d.name), d.span);
                        }
                        let id = TypeAliasId(next_alias);
                        next_alias += 1;
                        self.alias_visibility.insert(id, (m.id, d.is_pub));
                        exp.types.insert(
                            d.name.clone(),
                            TypeDefRef::Alias(id, d.is_pub, d.generics.len()),
                        );
                    }
                    Item::Struct(d) => {
                        if exp.types.contains_key(&d.name) {
                            return self.err(format!("構造体 {} が重複しています", d.name), d.span);
                        }
                        if m.is_sql_module && d.is_pub && d.generics.is_empty() && !d.is_tuple {
                            let fp = sql_struct_fingerprint(d);
                            if let Some(&shared_id) =
                                sql_shared_structs.get(&(d.name.clone(), fp.clone()))
                            {
                                exp.types.insert(
                                    d.name.clone(),
                                    TypeDefRef::Struct(shared_id, true, 0, false),
                                );
                                continue;
                            }
                            let id = HirStructId(next_struct);
                            next_struct += 1;
                            sql_shared_structs.insert((d.name.clone(), fp), id);
                            self.struct_visibility.insert(id, (m.id, d.is_pub));
                            let fnames: Vec<String> =
                                d.fields.iter().map(|(n, _)| n.clone()).collect();
                            self.struct_fields_meta
                                .insert(id, (d.name.clone(), false, fnames));
                            exp.types
                                .insert(d.name.clone(), TypeDefRef::Struct(id, d.is_pub, 0, false));
                            continue;
                        }
                        let id = HirStructId(next_struct);
                        next_struct += 1;
                        self.struct_visibility.insert(id, (m.id, d.is_pub));
                        if m.id == self.std_mod_id && d.name == "Pair" {
                            self.pair_struct = Some(id);
                        } else if m.is_builtin_lib && m.display_prefix == "collections" {
                            if d.name == "Map" {
                                self.map_struct = Some(id);
                            } else if d.name == "Set" {
                                self.set_struct = Some(id);
                            }
                        }
                        let fnames: Vec<String> = d.fields.iter().map(|(n, _)| n.clone()).collect();
                        self.struct_fields_meta
                            .insert(id, (d.name.clone(), d.is_tuple, fnames));
                        exp.types.insert(
                            d.name.clone(),
                            TypeDefRef::Struct(id, d.is_pub, d.generics.len(), d.is_tuple),
                        );
                        if d.is_tuple {
                            exp.ctors.insert(
                                d.name.clone(),
                                CtorRef::TupleStruct {
                                    struct_id: id,
                                    is_pub: d.is_pub,
                                    arity: d.fields.len(),
                                },
                            );
                        }
                    }
                    Item::Enum(d) => {
                        if exp.types.contains_key(&d.name) {
                            return self.err(format!("列挙型 {} が重複しています", d.name), d.span);
                        }
                        let id = HirEnumId(next_enum);
                        next_enum += 1;
                        self.enum_visibility.insert(id, (m.id, d.is_pub));
                        if m.id == self.std_mod_id {
                            if d.name == "Option" {
                                self.option_enum = Some(id);
                            } else if d.name == "Result" {
                                self.result_enum = Some(id);
                            }
                        } else if m.is_builtin_lib
                            && m.display_prefix == "json"
                            && d.name == "JsonValue"
                        {
                            self.json_value_enum = Some(id);
                        }
                        exp.types.insert(
                            d.name.clone(),
                            TypeDefRef::Enum(id, d.is_pub, d.generics.len()),
                        );
                        let mut vmeta = Vec::with_capacity(d.variants.len());
                        for (v_idx, v) in d.variants.iter().enumerate() {
                            let vfnames: Vec<String> =
                                v.fields.iter().map(|(n, _)| n.clone()).collect();
                            vmeta.push((v.name.clone(), v.is_record, vfnames));
                            let cref = CtorRef::Variant {
                                enum_id: id,
                                variant_index: v_idx,
                                is_pub: d.is_pub,
                                is_record: v.is_record,
                                field_count: v.fields.len(),
                            };
                            exp.ctors.insert(v.name.clone(), cref);
                            exp.scoped_variants
                                .insert((d.name.clone(), v.name.clone()), cref);
                        }
                        self.enum_variants_meta.insert(id, (d.name.clone(), vmeta));
                    }
                    Item::Trait(d) => {
                        if matches!(d.name.as_str(), "Console" | "Stderr" | "Async" | "Fail") {
                            return self.err(
                                format!("{} は組み込みケイパビリティで定義済みです", d.name),
                                d.span,
                            );
                        }
                        if exp.traits.contains_key(&d.name) {
                            return self
                                .err(format!("トレイト {} が重複しています", d.name), d.span);
                        }
                        if d.is_pub {
                            for tm in &d.methods {
                                if tm.effects.is_none() {
                                    return self.err(
                                        "公開トレイトのメソッドには with を明示してください",
                                        tm.span,
                                    );
                                }
                            }
                        }
                        let tid = TraitId(next_trait);
                        next_trait += 1;
                        self.trait_is_cap.insert(tid, false);
                        self.trait_visibility.insert(tid, (m.id, d.is_pub));
                        if m.id == self.std_mod_id {
                            match d.name.as_str() {
                                "Eq" => self.eq_trait = Some(tid),
                                "Ord" => self.ord_trait = Some(tid),
                                "Display" => self.display_trait = Some(tid),
                                _ => {}
                            }
                        }
                        exp.traits
                            .insert(d.name.clone(), (tid, d.is_pub, d.generics.len()));
                        self.trait_methods
                            .insert(tid, d.methods.iter().map(|tm| tm.name.clone()).collect());
                    }
                    Item::Capability(d) => {
                        if m.is_spec_only {
                            return self.err(
                                ".spec.hb 仕様ファイル内に capability 宣言は記述できません",
                                d.span,
                            );
                        }
                        if matches!(d.name.as_str(), "Console" | "Stderr" | "Async" | "Fail") {
                            return self.err(
                                format!("ケイパビリティ {} は組み込みで定義済みです", d.name),
                                d.span,
                            );
                        }
                        if exp.traits.contains_key(&d.name) {
                            return self.err(
                                format!("ケイパビリティ {} が重複しています", d.name),
                                d.span,
                            );
                        }
                        if d.is_pub {
                            for op in &d.ops {
                                if op.effects.is_none() {
                                    return self.err(
                                        "公開ケイパビリティの操作には with を明示してください",
                                        op.span,
                                    );
                                }
                            }
                        }
                        let tid = TraitId(next_trait);
                        next_trait += 1;
                        self.trait_is_cap.insert(tid, true);
                        self.trait_visibility.insert(tid, (m.id, d.is_pub));
                        if m.is_builtin_lib {
                            if m.display_prefix == "build" && d.name == "Build" {
                                self.build_trait = Some(tid);
                            } else if m.display_prefix == "fs" && d.name == "Fs" {
                                self.fs_trait = Some(tid);
                            } else if m.display_prefix == "env" && d.name == "Env" {
                                self.env_trait = Some(tid);
                            } else if m.display_prefix == "http" && d.name == "Http" {
                                self.http_trait = Some(tid);
                            }
                        }
                        exp.traits
                            .insert(d.name.clone(), (tid, d.is_pub, d.generics.len()));
                        self.trait_methods
                            .insert(tid, d.ops.iter().map(|op| op.name.clone()).collect());
                    }
                    Item::Fn(d) => {
                        if m.is_spec_only && d.owner_type.is_none() && d.name == "main" {
                            return self.err(
                                ".spec.hb 仕様ファイル内に main 関数は定義できません",
                                d.span,
                            );
                        }
                        if m.is_spec_only
                            && let Some(reqs) = &d.effects
                            && !reqs.is_empty()
                        {
                            return self.err(
                                ".spec.hb 仕様ファイル内の関数は純粋計算（with {}）のみ許可されます",
                                d.span,
                            );
                        }
                        if d.is_pub && d.effects.is_none() {
                            return self.err("公開関数には with を明示してください", d.span);
                        }
                        let fid = HirFnId(next_fn);
                        next_fn += 1;
                        if let Some(owner) = &d.owner_type {
                            if exp
                                .assoc_fns
                                .insert((owner.clone(), d.name.clone()), (fid, d.is_pub))
                                .is_some()
                            {
                                return self.err(
                                    format!("関数 {owner}::{} が重複しています", d.name),
                                    d.span,
                                );
                            }
                        } else if exp.fns.insert(d.name.clone(), (fid, d.is_pub)).is_some() {
                            return self.err(format!("関数 {} が重複しています", d.name), d.span);
                        }
                    }
                    Item::Extern(eb) => {
                        if m.is_spec_only {
                            return self.err(
                                ".spec.hb 仕様ファイル内に extern 宣言は記述できません",
                                eb.span,
                            );
                        }
                        for ef in &eb.fns {
                            let fid = HirFnId(next_fn);
                            next_fn += 1;
                            if exp.fns.insert(ef.name.clone(), (fid, ef.is_pub)).is_some() {
                                return self
                                    .err(format!("関数 {} が重複しています", ef.name), ef.span);
                            }
                        }
                    }
                    Item::Impl(_)
                    | Item::Test(_)
                    | Item::Verify(_)
                    | Item::Syntax(_)
                    | Item::Macro(_) => {}
                }
            }
            self.exports.insert(m.id, exp);
        }

        // `std::collections` の公開型・関連関数を `std` にも再エクスポートし、`use std -> *` でも利用可能にする
        let coll_types: Vec<(String, TypeDefRef)> = self.exports[&self.std_collections_mod_id]
            .types
            .iter()
            .filter(|(_, tref)| tref.is_pub())
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        let coll_assoc: Vec<((String, String), (HirFnId, bool))> = self.exports
            [&self.std_collections_mod_id]
            .assoc_fns
            .iter()
            .filter(|(_, (_, is_pub))| *is_pub)
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        if let Some(std_exp) = self.exports.get_mut(&self.std_mod_id) {
            for (k, v) in coll_types {
                std_exp.types.entry(k).or_insert(v);
            }
            for (k, v) in coll_assoc {
                std_exp.assoc_fns.entry(k).or_insert(v);
            }
        }

        self.next_fn_id = next_fn;
        Ok(())
    }

    pub(crate) fn build_import_scopes(
        &mut self,
        modules: &[LoadedModule],
        resolved_uses: &HashMap<(ModuleId, usize), ModuleId>,
    ) -> R<()> {
        let mut macro_names_by_mod: HashMap<ModuleId, HashSet<String>> = HashMap::new();
        for other in modules {
            let mut set = HashSet::new();
            for it in &other.ast.items {
                match it {
                    Item::Syntax(sd) => {
                        set.insert(sd.name.clone());
                    }
                    Item::Macro(md) => {
                        set.insert(md.name.clone());
                    }
                    _ => {}
                }
            }
            macro_names_by_mod.insert(other.id, set);
        }

        for m in modules {
            let mut scope = ModuleImportScope::default();
            // `<stem>.spec.hb` からは対になる `<stem>.hb` 内の全定義（非公開を含む）をそのまま参照可能にする
            if let Some(comp_id) = m.companion_of
                && let Some(comp_exp) = self.exports.get(&comp_id)
            {
                for (name, &tref) in &comp_exp.types {
                    push_unique_by(
                        &mut scope.imported_types,
                        name.clone(),
                        (comp_id, tref),
                        |a, b| a.1 == b.1,
                    );
                }
                for (name, &(tid, _, arity)) in &comp_exp.traits {
                    push_unique_by(
                        &mut scope.imported_traits,
                        name.clone(),
                        (comp_id, tid, arity),
                        |a, b| a.1 == b.1,
                    );
                }
                for (name, &(fid, _)) in &comp_exp.fns {
                    push_unique_by(
                        &mut scope.imported_fns,
                        name.clone(),
                        (comp_id, fid),
                        |a, b| a.1 == b.1,
                    );
                }
                for (key, &(fid, _)) in &comp_exp.assoc_fns {
                    push_unique_by(
                        &mut scope.imported_assoc_fns,
                        key.clone(),
                        (comp_id, fid),
                        |a, b| a.1 == b.1,
                    );
                }
                for (name, &cref) in &comp_exp.ctors {
                    push_unique_by(
                        &mut scope.imported_ctors,
                        name.clone(),
                        (comp_id, cref),
                        |a, b| a.1 == b.1,
                    );
                }
            }
            for (u_idx, u) in m.ast.uses.iter().enumerate() {
                let target_id = resolved_uses[&(m.id, u_idx)];
                let target_exp = &self.exports[&target_id];
                match &u.selection {
                    None => {
                        let short = u.path.last().unwrap().clone();
                        if let Some(&prev) = scope.qualified_mods.get(&short)
                            && prev != target_id
                        {
                            return self.err(
                                format!("モジュール名 {short} が重複してインポートされています"),
                                u.span,
                            );
                        }
                        scope.qualified_mods.insert(short, target_id);
                    }
                    Some(UseSelection::All) => {
                        for (name, &tref) in &target_exp.types {
                            if tref.is_pub() {
                                push_unique_by(
                                    &mut scope.imported_types,
                                    name.clone(),
                                    (target_id, tref),
                                    |a, b| a.1 == b.1,
                                );
                            }
                        }
                        for (name, &(tid, is_pub, arity)) in &target_exp.traits {
                            if is_pub {
                                push_unique_by(
                                    &mut scope.imported_traits,
                                    name.clone(),
                                    (target_id, tid, arity),
                                    |a, b| a.1 == b.1,
                                );
                            }
                        }
                        for (name, &(fid, is_pub)) in &target_exp.fns {
                            if is_pub {
                                push_unique_by(
                                    &mut scope.imported_fns,
                                    name.clone(),
                                    (target_id, fid),
                                    |a, b| a.1 == b.1,
                                );
                            }
                        }
                        for (key, &(fid, is_pub)) in &target_exp.assoc_fns {
                            if is_pub {
                                push_unique_by(
                                    &mut scope.imported_assoc_fns,
                                    key.clone(),
                                    (target_id, fid),
                                    |a, b| a.1 == b.1,
                                );
                            }
                        }
                        for (name, &cref) in &target_exp.ctors {
                            if cref.is_pub() {
                                push_unique_by(
                                    &mut scope.imported_ctors,
                                    name.clone(),
                                    (target_id, cref),
                                    |a, b| a.1 == b.1,
                                );
                            }
                        }
                    }
                    Some(UseSelection::Names(names)) => {
                        for (item_name, item_span) in names {
                            let mut matched = macro_names_by_mod
                                .get(&target_id)
                                .is_some_and(|set| set.contains(item_name));
                            let mut hit_private = false;

                            if let Some((owner, member)) = item_name.split_once("::") {
                                if let Some(&(fid, is_pub)) = target_exp
                                    .assoc_fns
                                    .get(&(owner.to_string(), member.to_string()))
                                {
                                    if !is_pub {
                                        return self.err(
                                            format!(
                                                "{item_name} は非公開のためインポートできません"
                                            ),
                                            *item_span,
                                        );
                                    }
                                    push_unique_by(
                                        &mut scope.imported_assoc_fns,
                                        (owner.to_string(), member.to_string()),
                                        (target_id, fid),
                                        |a, b| a.1 == b.1,
                                    );
                                    matched = true;
                                } else if let Some(&cref) = target_exp
                                    .scoped_variants
                                    .get(&(owner.to_string(), member.to_string()))
                                {
                                    if !cref.is_pub() {
                                        return self.err(
                                            format!(
                                                "{item_name} は非公開のためインポートできません"
                                            ),
                                            *item_span,
                                        );
                                    }
                                    push_unique_by(
                                        &mut scope.imported_ctors,
                                        member.to_string(),
                                        (target_id, cref),
                                        |a, b| a.1 == b.1,
                                    );
                                    matched = true;
                                }
                            } else {
                                if let Some(&tref) = target_exp.types.get(item_name) {
                                    if tref.is_pub() {
                                        push_unique_by(
                                            &mut scope.imported_types,
                                            item_name.clone(),
                                            (target_id, tref),
                                            |a, b| a.1 == b.1,
                                        );
                                        for ((owner, mname), &(fid, fpub)) in &target_exp.assoc_fns
                                        {
                                            if owner == item_name && fpub {
                                                push_unique_by(
                                                    &mut scope.imported_assoc_fns,
                                                    (owner.clone(), mname.clone()),
                                                    (target_id, fid),
                                                    |a, b| a.1 == b.1,
                                                );
                                            }
                                        }
                                        matched = true;
                                    } else {
                                        hit_private = true;
                                    }
                                }
                                if let Some(&(tid, is_pub, arity)) =
                                    target_exp.traits.get(item_name)
                                {
                                    if is_pub {
                                        push_unique_by(
                                            &mut scope.imported_traits,
                                            item_name.clone(),
                                            (target_id, tid, arity),
                                            |a, b| a.1 == b.1,
                                        );
                                        matched = true;
                                    } else {
                                        hit_private = true;
                                    }
                                }
                                if let Some(&(fid, is_pub)) = target_exp.fns.get(item_name) {
                                    if is_pub {
                                        push_unique_by(
                                            &mut scope.imported_fns,
                                            item_name.clone(),
                                            (target_id, fid),
                                            |a, b| a.1 == b.1,
                                        );
                                        matched = true;
                                    } else {
                                        hit_private = true;
                                    }
                                }
                                if let Some(&cref) = target_exp.ctors.get(item_name) {
                                    if cref.is_pub() {
                                        push_unique_by(
                                            &mut scope.imported_ctors,
                                            item_name.clone(),
                                            (target_id, cref),
                                            |a, b| a.1 == b.1,
                                        );
                                        matched = true;
                                    } else {
                                        hit_private = true;
                                    }
                                }
                            }

                            if !matched {
                                if hit_private {
                                    return self.err(
                                        format!("{item_name} は非公開のため参照できません"),
                                        *item_span,
                                    );
                                }
                                return self
                                    .err(format!("未定義のインポート名: {item_name}"), *item_span);
                            }
                        }
                    }
                }
            }
            self.imports.insert(m.id, scope);
        }
        Ok(())
    }
}

fn sql_struct_fingerprint(d: &StructDecl) -> String {
    let mut out = String::new();
    for (fname, fty) in &d.fields {
        out.push_str(fname);
        out.push(':');
        append_type_fp(fty, &mut out);
        out.push(';');
    }
    out
}

fn append_type_fp(ty: &TypeExpr, out: &mut String) {
    match &ty.kind {
        TypeExprKind::Named {
            module, name, args, ..
        } => {
            if let Some(m) = module {
                out.push_str(m);
                out.push_str("::");
            }
            out.push_str(name);
            if !args.is_empty() {
                out.push('<');
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    append_type_fp(a, out);
                }
                out.push('>');
            }
        }
        TypeExprKind::Fn {
            params,
            ret,
            effects,
        } => {
            out.push_str("fn(");
            for (i, p) in params.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                append_type_fp(p, out);
            }
            out.push_str(")->");
            append_type_fp(ret, out);
            out.push_str(&format!("#{}", effects.len()));
        }
        TypeExprKind::Refine {
            base, binder, pred, ..
        } => {
            append_type_fp(base, out);
            out.push('[');
            out.push_str(binder);
            out.push_str("->");
            append_expr_fp(pred, out);
            out.push(']');
        }
    }
}

fn append_expr_fp(e: &Expr, out: &mut String) {
    match &e.kind {
        ExprKind::Unit => out.push_str("()"),
        ExprKind::Int(n) => out.push_str(&n.to_string()),
        ExprKind::Float(f) => out.push_str(&format!("{f:?}")),
        ExprKind::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        ExprKind::Str(s) => out.push_str(&format!("{s:?}")),
        ExprKind::Path(segs, _) => out.push_str(&segs.join("::")),
        ExprKind::Unary { op, expr } => {
            out.push_str(&format!("{op:?}("));
            append_expr_fp(expr, out);
            out.push(')');
        }
        ExprKind::Binary { op, lhs, rhs } => {
            out.push('(');
            append_expr_fp(lhs, out);
            out.push_str(&format!("{op:?}"));
            append_expr_fp(rhs, out);
            out.push(')');
        }
        ExprKind::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            append_expr_fp(receiver, out);
            out.push('.');
            out.push_str(method);
            out.push('(');
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                append_expr_fp(a, out);
            }
            out.push(')');
        }
        ExprKind::Call { callee, args, .. } => {
            append_expr_fp(callee, out);
            out.push('(');
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                append_expr_fp(a, out);
            }
            out.push(')');
        }
        other => out.push_str(&format!("{other:?}")),
    }
}
