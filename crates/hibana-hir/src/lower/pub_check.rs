//! 公開宣言の非公開型リーク検査および `test` ブロック展開。

use super::{LowerCtx, TypeDefRef};
use crate::{
    HirEffectItem, HirFn, HirFnId, HirParam, HirType, HirTypeKind, HirVerify, HirVerifyId,
    HirWithReq, ModuleId,
};
use hibana_span::{R, Span};
use hibana_syntax::{Block, Stmt, TestBody, TestDecl, TestSuiteEntry, VerifyDecl};

impl LowerCtx {
    pub(crate) fn lower_test_decl(
        &mut self,
        td: &TestDecl,
        mod_id: ModuleId,
        functions: &mut Vec<HirFn>,
        tests: &mut Vec<(String, ModuleId, HirFnId)>,
    ) -> R<()> {
        let mut flat_cases: Vec<(String, Block, Span)> = Vec::new();
        match &td.body {
            TestBody::Simple(block) => {
                flat_cases.push((td.name.clone(), block.clone(), td.span));
            }
            TestBody::Suite { setup, entries } => {
                collect_suite_cases(&td.name, setup, entries, &mut flat_cases);
            }
        }
        for (idx, (label, block, case_span)) in flat_cases.into_iter().enumerate() {
            let fid = self.fresh_fn_id();
            let hbody = self.lower_block(&block)?;
            functions.push(HirFn {
                id: fid,
                module: mod_id,
                is_pub: false,
                is_spec_only: self.spec_only_mods.contains(&mod_id),
                owner: None,
                name: format!("$test_{}_{idx}", tests.len()),
                type_params: Vec::new(),
                effect_params: Vec::new(),
                params: Vec::new(),
                ret: HirType {
                    kind: HirTypeKind::Unit,
                    span: case_span,
                },
                effects: None,
                body: hbody,
                span: case_span,
            });
            tests.push((label, mod_id, fid));
        }
        Ok(())
    }

    pub(crate) fn lower_verify_decl(
        &mut self,
        vd: &VerifyDecl,
        mod_id: ModuleId,
        verifies: &mut Vec<HirVerify>,
    ) -> R<()> {
        let vid = HirVerifyId(verifies.len() as u32);
        self.push_scope();
        let mut params = Vec::with_capacity(vd.params.len());
        for (pname, pctx, pty) in &vd.params {
            let hty = self.lower_type(pty)?;
            let pid = self.bind_local(pname.clone(), *pctx, false);
            params.push(HirParam {
                id: pid,
                name: pname.clone(),
                ty: hty,
                span: pty.span,
            });
        }
        let prev_in_verify = self.in_verify_block;
        self.in_verify_block = true;
        let body_res = self.lower_block(&vd.body);
        self.in_verify_block = prev_in_verify;
        self.pop_scope();
        let body = body_res?;
        verifies.push(HirVerify {
            id: vid,
            module: mod_id,
            name: vd.name.clone(),
            params,
            body,
            span: vd.span,
        });
        Ok(())
    }

    pub(crate) fn reject_private_types_in_pub(
        &self,
        decl_mod: ModuleId,
        decl_name: &str,
        tys: &[HirType],
        effects: &Option<Vec<HirWithReq>>,
        span: Span,
    ) -> R<()> {
        let full_decl = match self.mod_prefixes.get(&decl_mod) {
            Some(p) if !p.is_empty() => format!("{p}::{decl_name}"),
            _ => decl_name.to_string(),
        };
        for ty in tys {
            if let Some(priv_name) = self.find_private_in_type(ty) {
                return self.err(
                    format!("公開宣言 {full_decl} に非公開型 {priv_name} は使えません"),
                    span,
                );
            }
        }
        if let Some(reqs) = effects {
            for r in reqs {
                if let HirEffectItem::Trait {
                    trait_id,
                    type_args,
                } = &r.item
                {
                    if let Some(&(tmod, is_pub)) = self.trait_visibility.get(trait_id)
                        && !is_pub
                    {
                        let tname = self.exports[&tmod]
                            .traits
                            .iter()
                            .find_map(|(n, &(id, _, _))| (id == *trait_id).then(|| n.clone()))
                            .unwrap_or_else(|| "?".into());
                        return self.err(
                            format!("公開宣言 {full_decl} に非公開型 {tname} は使えません"),
                            r.span,
                        );
                    }
                    for ta in type_args {
                        if let Some(priv_name) = self.find_private_in_type(ta) {
                            return self.err(
                                format!("公開宣言 {full_decl} に非公開型 {priv_name} は使えません"),
                                r.span,
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn find_private_in_type(&self, ty: &HirType) -> Option<String> {
        match &ty.kind {
            HirTypeKind::Struct(sid, args) => {
                if let Some(&(_, false)) = self.struct_visibility.get(sid) {
                    return Some(self.struct_fields_meta[sid].0.clone());
                }
                args.iter().find_map(|a| self.find_private_in_type(a))
            }
            HirTypeKind::Enum(eid, args) => {
                if let Some(&(_, false)) = self.enum_visibility.get(eid) {
                    return Some(self.enum_variants_meta[eid].0.clone());
                }
                args.iter().find_map(|a| self.find_private_in_type(a))
            }
            HirTypeKind::Alias(aid, args) => {
                if let Some(&(amod, false)) = self.alias_visibility.get(aid) {
                    let aname = self.exports[&amod]
                        .types
                        .iter()
                        .find_map(|(n, tref)| match tref {
                            TypeDefRef::Alias(id, _, _) if *id == *aid => Some(n.clone()),
                            _ => None,
                        })
                        .unwrap_or_else(|| "?".into());
                    return Some(aname);
                }
                args.iter().find_map(|a| self.find_private_in_type(a))
            }
            HirTypeKind::Vec(inner)
            | HirTypeKind::Ref(inner)
            | HirTypeKind::Refine { base: inner, .. } => self.find_private_in_type(inner),
            HirTypeKind::Fn {
                params,
                ret,
                effects,
            } => {
                for p in params {
                    if let Some(hit) = self.find_private_in_type(p) {
                        return Some(hit);
                    }
                }
                if let Some(hit) = self.find_private_in_type(ret) {
                    return Some(hit);
                }
                for req in effects {
                    if let HirEffectItem::Trait {
                        trait_id,
                        type_args,
                    } = &req.item
                    {
                        if let Some(&(tmod, false)) = self.trait_visibility.get(trait_id) {
                            let tname = self.exports[&tmod]
                                .traits
                                .iter()
                                .find_map(|(n, &(id, _, _))| (id == *trait_id).then(|| n.clone()))
                                .unwrap_or_else(|| "?".into());
                            return Some(tname);
                        }
                        for ta in type_args {
                            if let Some(hit) = self.find_private_in_type(ta) {
                                return Some(hit);
                            }
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }
}

fn collect_suite_cases(
    prefix: &str,
    setup: &[Stmt],
    entries: &[TestSuiteEntry],
    out: &mut Vec<(String, Block, Span)>,
) {
    for entry in entries {
        match entry {
            TestSuiteEntry::It { name, body, span } => {
                let label = format!("{prefix} / {name}");
                let mut stmts = setup.to_vec();
                stmts.extend(body.stmts.clone());
                out.push((
                    label,
                    Block {
                        stmts,
                        tail: body.tail.clone(),
                        span: body.span,
                    },
                    *span,
                ));
            }
            TestSuiteEntry::Describe {
                name,
                setup: sub_setup,
                entries: sub_entries,
                ..
            } => {
                let label = format!("{prefix} / {name}");
                let mut combined = setup.to_vec();
                combined.extend(sub_setup.iter().cloned());
                collect_suite_cases(&label, &combined, sub_entries, out);
            }
        }
    }
}
