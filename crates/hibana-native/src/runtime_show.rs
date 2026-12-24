//! `RepDesc` 駆動の動的構造等値比較（`rt_deep_eq_any`）および動的値文字列化（`rt_show_any`, `rt_quote_str`）。

use crate::layout::{
    DESC_BOOL, DESC_ENUM, DESC_FLOAT, DESC_FN, DESC_INT_64, DESC_INT_U8, DESC_REF, DESC_STR,
    DESC_STRUCT, DESC_UNIT, DESC_VEC, RodataPool,
};
use crate::lir::{Cond, LirFunc, LirInst, MemWidth, RegClass};
use crate::lir_build::LirBuilder;
use crate::os_entry::RuntimeSyms;
use hibana_core::CmpOp;

pub fn build_show_runtime_funcs(syms: &RuntimeSyms, pool: &RodataPool, out: &mut Vec<LirFunc>) {
    out.push(build_rt_deep_eq_any(syms));
    out.push(build_rt_quote_str(syms));
    out.push(build_rt_show_any(syms, pool));
}

fn build_rt_deep_eq_any(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_deep_eq_any, "__rt_deep_eq_any", Some(RegClass::Gpr));
    let desc_off = b.param(RegClass::Gpr);
    let a = b.param(RegClass::Gpr);
    let c = b.param(RegClass::Gpr);

    let ro_base = b.rodata_addr(0);
    let desc = b.add(ro_base, desc_off);
    let kind = b.load(desc, 0, MemWidth::U32);

    let unit_blk = b.new_block();
    let bits_blk = b.new_block();
    let flt_blk = b.new_block();
    let str_blk = b.new_block();
    let vec_blk = b.new_block();
    let struct_blk = b.new_block();
    let enum_blk = b.new_block();
    let check1 = b.new_block();

    let c_unit = b.iconst(i64::from(DESC_UNIT));
    b.br_cmp(Cond::Eq, kind, c_unit, unit_blk);
    b.jmp(check1);

    b.switch_to(unit_blk);
    b.ret(Some(b.iconst(1)));

    b.switch_to(check1);
    b.br_cmp(Cond::Eq, kind, b.iconst(i64::from(DESC_FLOAT)), flt_blk);
    b.br_cmp(Cond::Eq, kind, b.iconst(i64::from(DESC_STR)), str_blk);
    b.br_cmp(Cond::Eq, kind, b.iconst(i64::from(DESC_VEC)), vec_blk);
    b.br_cmp(Cond::Eq, kind, b.iconst(i64::from(DESC_STRUCT)), struct_blk);
    b.br_cmp(Cond::Eq, kind, b.iconst(i64::from(DESC_ENUM)), enum_blk);
    b.jmp(bits_blk);

    b.switch_to(bits_blk);
    b.ret(Some(b.icmp(Cond::Eq, a, c)));

    b.switch_to(flt_blk);
    let xa = b.xmm();
    let xc = b.xmm();
    b.emit(LirInst::BitcastGprToXmm { dst: xa, src: a });
    b.emit(LirInst::BitcastGprToXmm { dst: xc, src: c });
    b.ret(Some(b.fcmp(CmpOp::Eq, xa, xc)));

    b.switch_to(str_blk);
    b.ret(Some(b.call_gpr(syms.rt_str_eq, vec![a, c])));

    b.switch_to(vec_blk);
    let stride = b.load(desc, 4, MemWidth::U32);
    let edesc = b.load(desc, 8, MemWidth::U32);
    let la = b.load(a, 0, MemWidth::U64);
    let lc = b.load(c, 0, MemWidth::U64);
    let ret_false = b.new_block();
    let ret_true = b.new_block();
    let v_cond = b.new_block();
    let v_body = b.new_block();
    b.br_cmp(Cond::Ne, la, lc, ret_false);
    let da = b.load(a, 16, MemWidth::U64);
    let dc = b.load(c, 16, MemWidth::U64);
    let vi = b.iconst(0);
    b.jmp(v_cond);

    b.switch_to(v_cond);
    b.br_cmp(Cond::Below, vi, la, v_body);
    b.jmp(ret_true);

    b.switch_to(v_body);
    let off_b = b.mul(vi, stride);
    let pa = b.add(da, off_b);
    let pc = b.add(dc, off_b);
    let va = b.gpr();
    let vc = b.gpr();
    let load1 = b.new_block();
    let load8 = b.new_block();
    let cmp_elem = b.new_block();
    b.br_cmp(Cond::Eq, stride, b.iconst(1), load1);
    b.jmp(load8);

    b.switch_to(load1);
    b.mov(va, b.load(pa, 0, MemWidth::U8));
    b.mov(vc, b.load(pc, 0, MemWidth::U8));
    b.jmp(cmp_elem);

    b.switch_to(load8);
    b.mov(va, b.load(pa, 0, MemWidth::U64));
    b.mov(vc, b.load(pc, 0, MemWidth::U64));
    b.jmp(cmp_elem);

    b.switch_to(cmp_elem);
    let ok_e = b.call_gpr(syms.rt_deep_eq_any, vec![edesc, va, vc]);
    b.br_if(ok_e, false, ret_false);
    b.mov(vi, b.add_imm(vi, 1));
    b.jmp(v_cond);

    b.switch_to(struct_blk);
    let nf = b.load(desc, 12, MemWidth::U32);
    let si = b.iconst(0);
    let s_cond = b.new_block();
    let s_body = b.new_block();
    b.jmp(s_cond);

    b.switch_to(s_cond);
    b.br_cmp(Cond::Below, si, nf, s_body);
    b.jmp(ret_true);

    b.switch_to(s_body);
    let d_ptr = b.add(desc, b.mul_imm(si, 8));
    let fdesc = b.load(d_ptr, 20, MemWidth::U32);
    let foff = b.mul_imm(si, 8);
    let fa = b.load(b.add(a, foff), 0, MemWidth::U64);
    let fc = b.load(b.add(c, foff), 0, MemWidth::U64);
    let fok = b.call_gpr(syms.rt_deep_eq_any, vec![fdesc, fa, fc]);
    b.br_if(fok, false, ret_false);
    b.mov(si, b.add_imm(si, 1));
    b.jmp(s_cond);

    b.switch_to(enum_blk);
    let ta = b.load(a, 0, MemWidth::U64);
    let tc = b.load(c, 0, MemWidth::U64);
    b.br_cmp(Cond::Ne, ta, tc, ret_false);
    let voff_ptr = b.add(desc, b.mul_imm(ta, 4));
    let vinfo_off = b.load(voff_ptr, 8, MemWidth::U32);
    let vinfo = b.add(ro_base, vinfo_off);
    let vnf = b.load(vinfo, 4, MemWidth::U32);
    let ei = b.iconst(0);
    let e_cond = b.new_block();
    let e_body = b.new_block();
    b.jmp(e_cond);

    b.switch_to(e_cond);
    b.br_cmp(Cond::Below, ei, vnf, e_body);
    b.jmp(ret_true);

    b.switch_to(e_body);
    let ef_desc = b.load(b.add(vinfo, b.mul_imm(ei, 4)), 8, MemWidth::U32);
    let efoff = b.add_imm(b.mul_imm(ei, 8), 8);
    let efa = b.load(b.add(a, efoff), 0, MemWidth::U64);
    let efc = b.load(b.add(c, efoff), 0, MemWidth::U64);
    let efok = b.call_gpr(syms.rt_deep_eq_any, vec![ef_desc, efa, efc]);
    b.br_if(efok, false, ret_false);
    b.mov(ei, b.add_imm(ei, 1));
    b.jmp(e_cond);

    b.switch_to(ret_true);
    b.ret(Some(b.iconst(1)));

    b.switch_to(ret_false);
    b.ret(Some(b.iconst(0)));
    b.finish()
}

fn build_rt_quote_str(syms: &RuntimeSyms) -> LirFunc {
    let b = LirBuilder::new(syms.rt_quote_str, "__rt_quote_str", Some(RegClass::Gpr));
    let s = b.param(RegClass::Gpr);
    let len = b.load(s, 0, MemWidth::U64);
    let cap = b.add_imm(b.mul_imm(len, 2), 10);
    let buf = b.call_gpr(syms.rt_alloc, vec![cap]);
    let raw_out = b.add_imm(buf, 8);

    let sq = b.iconst(i64::from(b'"'));
    let bs = b.iconst(i64::from(b'\\'));
    let nl = b.iconst(i64::from(b'\n'));
    let cr = b.iconst(i64::from(b'\r'));
    let tb = b.iconst(i64::from(b'\t'));

    b.store(raw_out, 0, sq, MemWidth::U8);
    let out_i = b.iconst(1);
    let i = b.iconst(0);

    let cond_blk = b.new_block();
    let body_blk = b.new_block();
    let esc_bs = b.new_block();
    let esc_sq = b.new_block();
    let esc_nl = b.new_block();
    let esc_cr = b.new_block();
    let esc_tb = b.new_block();
    let raw_ch = b.new_block();
    let step_blk = b.new_block();
    let done_blk = b.new_block();
    b.jmp(cond_blk);

    b.switch_to(cond_blk);
    b.br_cmp(Cond::Below, i, len, body_blk);
    b.jmp(done_blk);

    b.switch_to(body_blk);
    let ch = b.load(b.add(s, i), 8, MemWidth::U8);
    b.br_cmp(Cond::Eq, ch, bs, esc_bs);
    b.br_cmp(Cond::Eq, ch, sq, esc_sq);
    b.br_cmp(Cond::Eq, ch, nl, esc_nl);
    b.br_cmp(Cond::Eq, ch, cr, esc_cr);
    b.br_cmp(Cond::Eq, ch, tb, esc_tb);
    b.jmp(raw_ch);

    for (blk, ch2) in [
        (esc_bs, b'\\'),
        (esc_sq, b'"'),
        (esc_nl, b'n'),
        (esc_cr, b'r'),
        (esc_tb, b't'),
    ] {
        b.switch_to(blk);
        let p = b.add(raw_out, out_i);
        b.store(p, 0, bs, MemWidth::U8);
        b.store(p, 1, b.iconst(i64::from(ch2)), MemWidth::U8);
        b.mov(out_i, b.add_imm(out_i, 2));
        b.jmp(step_blk);
    }

    b.switch_to(raw_ch);
    b.store(b.add(raw_out, out_i), 0, ch, MemWidth::U8);
    b.mov(out_i, b.add_imm(out_i, 1));
    b.jmp(step_blk);

    b.switch_to(step_blk);
    b.mov(i, b.add_imm(i, 1));
    b.jmp(cond_blk);

    b.switch_to(done_blk);
    b.store(b.add(raw_out, out_i), 0, sq, MemWidth::U8);
    b.store(buf, 0, b.add_imm(out_i, 1), MemWidth::U64);
    b.ret(Some(buf));
    b.finish()
}

fn build_rt_show_any(syms: &RuntimeSyms, pool: &RodataPool) -> LirFunc {
    let b = LirBuilder::new(syms.rt_show_any, "__rt_show_any", Some(RegClass::Gpr));
    let desc_off = b.param(RegClass::Gpr);
    let val = b.param(RegClass::Gpr);

    let ro_base = b.rodata_addr(0);
    let desc = b.add(ro_base, desc_off);
    let kind = b.load(desc, 0, MemWidth::U32);

    let b_unit = b.new_block();
    let b_bool = b.new_block();
    let b_int = b.new_block();
    let b_flt = b.new_block();
    let b_str = b.new_block();
    let b_ref = b.new_block();
    let b_fn = b.new_block();
    let b_vec = b.new_block();
    let b_struct = b.new_block();
    let b_enum = b.new_block();

    b.br_cmp(Cond::Eq, kind, b.iconst(i64::from(DESC_BOOL)), b_bool);
    b.br_cmp(Cond::Eq, kind, b.iconst(i64::from(DESC_INT_U8)), b_int);
    b.br_cmp(Cond::Eq, kind, b.iconst(i64::from(DESC_INT_64)), b_int);
    b.br_cmp(Cond::Eq, kind, b.iconst(i64::from(DESC_FLOAT)), b_flt);
    b.br_cmp(Cond::Eq, kind, b.iconst(i64::from(DESC_STR)), b_str);
    b.br_cmp(Cond::Eq, kind, b.iconst(i64::from(DESC_REF)), b_ref);
    b.br_cmp(Cond::Eq, kind, b.iconst(i64::from(DESC_FN)), b_fn);
    b.br_cmp(Cond::Eq, kind, b.iconst(i64::from(DESC_VEC)), b_vec);
    b.br_cmp(Cond::Eq, kind, b.iconst(i64::from(DESC_STRUCT)), b_struct);
    b.br_cmp(Cond::Eq, kind, b.iconst(i64::from(DESC_ENUM)), b_enum);
    b.jmp(b_unit);

    b.switch_to(b_unit);
    b.ret(Some(b.rodata_addr(pool.str_unit)));

    b.switch_to(b_bool);
    let bt = b.new_block();
    let bf = b.new_block();
    b.br_if(val, true, bt);
    b.jmp(bf);
    b.switch_to(bt);
    b.ret(Some(b.rodata_addr(pool.str_true)));
    b.switch_to(bf);
    b.ret(Some(b.rodata_addr(pool.str_false)));

    b.switch_to(b_int);
    b.ret(Some(b.call_gpr(syms.rt_i64_to_str, vec![val])));

    b.switch_to(b_flt);
    b.ret(Some(b.call_gpr(syms.rt_f64_to_str, vec![val])));

    b.switch_to(b_str);
    b.ret(Some(b.call_gpr(syms.rt_quote_str, vec![val])));

    b.switch_to(b_ref);
    b.ret(Some(b.rodata_addr(pool.str_ref)));

    b.switch_to(b_fn);
    b.ret(Some(b.rodata_addr(pool.str_fn)));

    b.switch_to(b_vec);
    let stride = b.load(desc, 4, MemWidth::U32);
    let edesc = b.load(desc, 8, MemWidth::U32);
    let vlen = b.load(val, 0, MemWidth::U64);
    let vdata = b.load(val, 16, MemWidth::U64);
    let acc = b.rodata_addr(pool.str_lbrack);
    let vi = b.iconst(0);
    let v_cond = b.new_block();
    let v_body = b.new_block();
    let v_elem = b.new_block();
    let v_done = b.new_block();
    b.jmp(v_cond);

    b.switch_to(v_cond);
    b.br_cmp(Cond::Below, vi, vlen, v_body);
    b.jmp(v_done);

    b.switch_to(v_body);
    b.br_if(vi, false, v_elem);
    let comma = b.rodata_addr(pool.str_comma_sp);
    b.mov(acc, b.call_gpr(syms.rt_str_concat, vec![acc, comma]));
    b.jmp(v_elem);

    b.switch_to(v_elem);
    let ep = b.add(vdata, b.mul(vi, stride));
    let ev = b.gpr();
    let l1 = b.new_block();
    let l8 = b.new_block();
    let fmt_e = b.new_block();
    b.br_cmp(Cond::Eq, stride, b.iconst(1), l1);
    b.jmp(l8);
    b.switch_to(l1);
    b.mov(ev, b.load(ep, 0, MemWidth::U8));
    b.jmp(fmt_e);
    b.switch_to(l8);
    b.mov(ev, b.load(ep, 0, MemWidth::U64));
    b.jmp(fmt_e);
    b.switch_to(fmt_e);
    let es = b.call_gpr(syms.rt_show_any, vec![edesc, ev]);
    b.mov(acc, b.call_gpr(syms.rt_str_concat, vec![acc, es]));
    b.mov(vi, b.add_imm(vi, 1));
    b.jmp(v_cond);

    b.switch_to(v_done);
    let rb = b.rodata_addr(pool.str_rbrack);
    b.ret(Some(b.call_gpr(syms.rt_str_concat, vec![acc, rb])));

    b.switch_to(b_struct);
    let sname_off = b.load(desc, 4, MemWidth::U32);
    let is_tup = b.load(desc, 8, MemWidth::U32);
    let snf = b.load(desc, 12, MemWidth::U32);
    let sname = b.add(ro_base, sname_off);

    let s_tup_blk = b.new_block();
    let s_rec_chk = b.new_block();
    let s_rec_empty = b.new_block();
    let s_rec_nonempty = b.new_block();
    b.br_if(is_tup, true, s_tup_blk);
    b.jmp(s_rec_chk);

    b.switch_to(s_rec_chk);
    b.br_if(snf, false, s_rec_empty);
    b.jmp(s_rec_nonempty);

    b.switch_to(s_rec_empty);
    let eb_str = b.rodata_addr(pool.str_empty_brace);
    b.ret(Some(b.call_gpr(syms.rt_str_concat, vec![sname, eb_str])));

    b.switch_to(s_tup_blk);
    let lp = b.rodata_addr(pool.str_lparen);
    let tacc = b.call_gpr(syms.rt_str_concat, vec![sname, lp]);
    let ti = b.iconst(0);
    let t_cond = b.new_block();
    let t_body = b.new_block();
    let t_field = b.new_block();
    let t_done = b.new_block();
    b.jmp(t_cond);
    b.switch_to(t_cond);
    b.br_cmp(Cond::Below, ti, snf, t_body);
    b.jmp(t_done);
    b.switch_to(t_body);
    b.br_if(ti, false, t_field);
    let tcm = b.rodata_addr(pool.str_comma_sp);
    b.mov(tacc, b.call_gpr(syms.rt_str_concat, vec![tacc, tcm]));
    b.jmp(t_field);
    b.switch_to(t_field);
    let tf_desc = b.load(b.add(desc, b.mul_imm(ti, 8)), 20, MemWidth::U32);
    let tf_val = b.load(b.add(val, b.mul_imm(ti, 8)), 0, MemWidth::U64);
    let tf_str = b.call_gpr(syms.rt_show_any, vec![tf_desc, tf_val]);
    b.mov(tacc, b.call_gpr(syms.rt_str_concat, vec![tacc, tf_str]));
    b.mov(ti, b.add_imm(ti, 1));
    b.jmp(t_cond);
    b.switch_to(t_done);
    let rp = b.rodata_addr(pool.str_rparen);
    b.ret(Some(b.call_gpr(syms.rt_str_concat, vec![tacc, rp])));

    b.switch_to(s_rec_nonempty);
    let lb = b.rodata_addr(pool.str_lbrace_sp);
    let racc = b.call_gpr(syms.rt_str_concat, vec![sname, lb]);
    let ri = b.iconst(0);
    let r_cond = b.new_block();
    let r_body = b.new_block();
    let r_field = b.new_block();
    let r_done = b.new_block();
    b.jmp(r_cond);
    b.switch_to(r_cond);
    b.br_cmp(Cond::Below, ri, snf, r_body);
    b.jmp(r_done);
    b.switch_to(r_body);
    b.br_if(ri, false, r_field);
    let rcm = b.rodata_addr(pool.str_comma_sp);
    b.mov(racc, b.call_gpr(syms.rt_str_concat, vec![racc, rcm]));
    b.jmp(r_field);
    b.switch_to(r_field);
    let rd_ptr = b.add(desc, b.mul_imm(ri, 8));
    let rfn_off = b.load(rd_ptr, 16, MemWidth::U32);
    let rfd_off = b.load(rd_ptr, 20, MemWidth::U32);
    let rfname = b.add(ro_base, rfn_off);
    let rfval = b.load(b.add(val, b.mul_imm(ri, 8)), 0, MemWidth::U64);
    let col_sp = b.rodata_addr(pool.str_colon_sp);
    let racc1 = b.call_gpr(syms.rt_str_concat, vec![racc, rfname]);
    let racc2 = b.call_gpr(syms.rt_str_concat, vec![racc1, col_sp]);
    let rfstr = b.call_gpr(syms.rt_show_any, vec![rfd_off, rfval]);
    b.mov(racc, b.call_gpr(syms.rt_str_concat, vec![racc2, rfstr]));
    b.mov(ri, b.add_imm(ri, 1));
    b.jmp(r_cond);
    b.switch_to(r_done);
    let rbr = b.rodata_addr(pool.str_sp_rbrace);
    b.ret(Some(b.call_gpr(syms.rt_str_concat, vec![racc, rbr])));

    b.switch_to(b_enum);
    let tag = b.load(val, 0, MemWidth::U64);
    let vinfo_off = b.load(b.add(desc, b.mul_imm(tag, 4)), 8, MemWidth::U32);
    let vinfo = b.add(ro_base, vinfo_off);
    let vname_off = b.load(vinfo, 0, MemWidth::U32);
    let vnf = b.load(vinfo, 4, MemWidth::U32);
    let vname = b.add(ro_base, vname_off);

    let e_unit = b.new_block();
    let e_payload = b.new_block();
    b.br_if(vnf, false, e_unit);
    b.jmp(e_payload);

    b.switch_to(e_unit);
    b.ret(Some(vname));

    b.switch_to(e_payload);
    let elp = b.rodata_addr(pool.str_lparen);
    let eacc = b.call_gpr(syms.rt_str_concat, vec![vname, elp]);
    let ei = b.iconst(0);
    let e_cond = b.new_block();
    let e_body = b.new_block();
    let e_fld = b.new_block();
    let e_done = b.new_block();
    b.jmp(e_cond);
    b.switch_to(e_cond);
    b.br_cmp(Cond::Below, ei, vnf, e_body);
    b.jmp(e_done);
    b.switch_to(e_body);
    b.br_if(ei, false, e_fld);
    let ecm = b.rodata_addr(pool.str_comma_sp);
    b.mov(eacc, b.call_gpr(syms.rt_str_concat, vec![eacc, ecm]));
    b.jmp(e_fld);
    b.switch_to(e_fld);
    let ef_desc = b.load(b.add(vinfo, b.mul_imm(ei, 4)), 8, MemWidth::U32);
    let ef_val = b.load(b.add(val, b.add_imm(b.mul_imm(ei, 8), 8)), 0, MemWidth::U64);
    let ef_str = b.call_gpr(syms.rt_show_any, vec![ef_desc, ef_val]);
    b.mov(eacc, b.call_gpr(syms.rt_str_concat, vec![eacc, ef_str]));
    b.mov(ei, b.add_imm(ei, 1));
    b.jmp(e_cond);
    b.switch_to(e_done);
    let erp = b.rodata_addr(pool.str_rparen);
    b.ret(Some(b.call_gpr(syms.rt_str_concat, vec![eacc, erp])));

    b.finish()
}
