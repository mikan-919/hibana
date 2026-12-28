//! 関数・証明義務単位の決定論 128bit ハッシュメモ化キャッシュ（Early Cutoff Proof Cache）。
//!
//! - 外部クレート依存ゼロの 2 レーン SplitMix64/FNV-1a 決定論 128bit ハッシュを使用。
//! - 証明ゴールと推移的関連仮定集合（Cone of Influence）を自由変数の出現順で α 正規化してハッシュ化し、
//!   関数編集時にも未変更関数の証明義務や別関数内の同型証明義務を O(1) でヒットさせる。

use crate::solver::{SymTerm, SymVar};
use hibana_core::CmpOp;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

const CACHE_DOMAIN_V1: u64 = 0x4842_4E32_5052_4631;
const MAX_CACHE_ENTRIES: usize = 65_536;

static CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static CACHE_MISSES: AtomicU64 = AtomicU64::new(0);

fn global_table() -> &'static Mutex<HashMap<u128, bool>> {
    static TABLE: OnceLock<Mutex<HashMap<u128, bool>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::with_capacity(1024)))
}

/// 証明キャッシュの統計スナップショット。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProofCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub entries: usize,
}

/// 現在の証明メモ化キャッシュ統計を取得する。
pub fn proof_cache_stats() -> ProofCacheStats {
    let entries = global_table().lock().map(|g| g.len()).unwrap_or(0);
    ProofCacheStats {
        hits: CACHE_HITS.load(Ordering::Relaxed),
        misses: CACHE_MISSES.load(Ordering::Relaxed),
        entries,
    }
}

/// 証明メモ化キャッシュと統計カウンタをリセットする（ベンチマーク・単体検証用）。
pub fn clear_proof_cache() {
    if let Ok(mut g) = global_table().lock() {
        g.clear();
    }
    CACHE_HITS.store(0, Ordering::Relaxed);
    CACHE_MISSES.store(0, Ordering::Relaxed);
}

pub(crate) fn lookup_obligation(key: u128) -> Option<bool> {
    let hit = global_table().lock().ok()?.get(&key).copied();
    if hit.is_some() {
        CACHE_HITS.fetch_add(1, Ordering::Relaxed);
    } else {
        CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
    }
    hit
}

pub(crate) fn store_obligation(key: u128, proved: bool) {
    if let Ok(mut g) = global_table().lock() {
        if g.len() >= MAX_CACHE_ENTRIES {
            g.clear();
        }
        g.insert(key, proved);
    }
}

/// ゴールに関連する仮定の推移閉包（Cone of Influence）のみを抽出し、α 正規化した 128bit キーを算出する。
pub(crate) fn canonical_obligation_key(facts: &[SymTerm], goal: &SymTerm) -> u128 {
    let mut active_atoms: HashSet<u64> = HashSet::new();
    collect_atom_tags(goal, &mut active_atoms);

    let mut selected = vec![false; facts.len()];
    if !active_atoms.is_empty() {
        loop {
            let mut grown = false;
            for (i, f) in facts.iter().enumerate() {
                if selected[i] {
                    continue;
                }
                let mut fatoms = HashSet::new();
                collect_atom_tags(f, &mut fatoms);
                // 定数矛盾（自由変数を持たない偽仮定）または関連変数を共有する仮定を取り込む
                if fatoms.is_empty() || fatoms.iter().any(|a| active_atoms.contains(a)) {
                    selected[i] = true;
                    for a in fatoms {
                        if active_atoms.insert(a) {
                            grown = true;
                        }
                    }
                }
            }
            if !grown {
                break;
            }
        }
    } else {
        // `goal` が `Bool(false)` 等で自由変数を持たない場合は全仮定を取り込む（矛盾分岐検証）
        selected.fill(true);
    }

    let mut alpha = AlphaMap::default();
    let mut h = Hasher128::new(CACHE_DOMAIN_V1);
    h.write_u8(0xA1);
    hash_term_alpha(goal, &mut alpha, &mut h);

    // 選択された仮定群の順序を正規化しつつ α 番号を確定する
    let mut fact_digests: Vec<(u128, usize)> = Vec::new();
    for (i, f) in facts.iter().enumerate() {
        if selected[i] {
            let mut fh = Hasher128::new(0xF00D_CAFE_1234_5678);
            let mut local_alpha = AlphaMap::default();
            hash_term_alpha(f, &mut local_alpha, &mut fh);
            fact_digests.push((fh.finish(), i));
        }
    }
    fact_digests.sort_unstable_by_key(|(d, _)| *d);
    fact_digests.dedup_by(|a, b| a.0 == b.0 && facts[a.1] == facts[b.1]);

    h.write_u64(fact_digests.len() as u64);
    for (_, idx) in fact_digests {
        h.write_u8(0xB2);
        hash_term_alpha(&facts[idx], &mut alpha, &mut h);
    }
    h.finish()
}

fn collect_atom_tags(t: &SymTerm, out: &mut HashSet<u64>) {
    match t {
        SymTerm::Var(SymVar(v)) => {
            out.insert((1u64 << 32) | u64::from(*v));
        }
        SymTerm::FloatVar(SymVar(v)) => {
            out.insert((2u64 << 32) | u64::from(*v));
        }
        SymTerm::Opaque(id) => {
            out.insert((3u64 << 32) | u64::from(*id));
        }
        SymTerm::Int(_) | SymTerm::FloatBits(_) | SymTerm::Bool(_) | SymTerm::Str(_) => {}
        SymTerm::Neg(x)
        | SymTerm::Not(x)
        | SymTerm::Len(x)
        | SymTerm::VariantTag(x)
        | SymTerm::Field(x, _) => {
            collect_atom_tags(x, out);
        }
        SymTerm::App(_, args) => {
            for a in args {
                collect_atom_tags(a, out);
            }
        }
        SymTerm::Add(a, b)
        | SymTerm::Sub(a, b)
        | SymTerm::Mul(a, b)
        | SymTerm::Cmp(_, a, b)
        | SymTerm::And(a, b)
        | SymTerm::Or(a, b) => {
            collect_atom_tags(a, out);
            collect_atom_tags(b, out);
        }
    }
}

#[derive(Default)]
struct AlphaMap {
    map: HashMap<u64, u32>,
}

impl AlphaMap {
    fn index_of(&mut self, raw_key: u64) -> u32 {
        let next = self.map.len() as u32;
        *self.map.entry(raw_key).or_insert(next)
    }
}

fn hash_term_alpha(t: &SymTerm, alpha: &mut AlphaMap, h: &mut Hasher128) {
    match t {
        SymTerm::Int(n) => {
            h.write_u8(1);
            h.write_u128(*n as u128);
        }
        SymTerm::FloatBits(b) => {
            h.write_u8(2);
            h.write_u64(*b);
        }
        SymTerm::Bool(b) => {
            h.write_u8(3);
            h.write_u8(u8::from(*b));
        }
        SymTerm::Str(s) => {
            h.write_u8(20);
            h.write_u64(s.len() as u64);
            for b in s.as_bytes() {
                h.write_u8(*b);
            }
        }
        SymTerm::Var(SymVar(v)) => {
            h.write_u8(4);
            let idx = alpha.index_of((1u64 << 32) | u64::from(*v));
            h.write_u32(idx);
        }
        SymTerm::FloatVar(SymVar(v)) => {
            h.write_u8(5);
            let idx = alpha.index_of((2u64 << 32) | u64::from(*v));
            h.write_u32(idx);
        }
        SymTerm::Opaque(v) => {
            h.write_u8(6);
            let idx = alpha.index_of((3u64 << 32) | u64::from(*v));
            h.write_u32(idx);
        }
        SymTerm::Len(x) => {
            h.write_u8(7);
            hash_term_alpha(x, alpha, h);
        }
        SymTerm::VariantTag(x) => {
            h.write_u8(21);
            hash_term_alpha(x, alpha, h);
        }
        SymTerm::Field(x, fname) => {
            h.write_u8(8);
            h.write_bytes(fname.as_bytes());
            hash_term_alpha(x, alpha, h);
        }
        SymTerm::App(fname, args) => {
            h.write_u8(17);
            h.write_bytes(fname.as_bytes());
            h.write_u32(args.len() as u32);
            for a in args {
                hash_term_alpha(a, alpha, h);
            }
        }
        SymTerm::Neg(x) => {
            h.write_u8(9);
            hash_term_alpha(x, alpha, h);
        }
        SymTerm::Add(a, b) => {
            h.write_u8(10);
            hash_term_alpha(a, alpha, h);
            hash_term_alpha(b, alpha, h);
        }
        SymTerm::Sub(a, b) => {
            h.write_u8(11);
            hash_term_alpha(a, alpha, h);
            hash_term_alpha(b, alpha, h);
        }
        SymTerm::Mul(a, b) => {
            h.write_u8(12);
            hash_term_alpha(a, alpha, h);
            hash_term_alpha(b, alpha, h);
        }
        SymTerm::Cmp(op, a, b) => {
            h.write_u8(13);
            h.write_u8(cmp_tag(*op));
            hash_term_alpha(a, alpha, h);
            hash_term_alpha(b, alpha, h);
        }
        SymTerm::Not(x) => {
            h.write_u8(14);
            hash_term_alpha(x, alpha, h);
        }
        SymTerm::And(a, b) => {
            h.write_u8(15);
            hash_term_alpha(a, alpha, h);
            hash_term_alpha(b, alpha, h);
        }
        SymTerm::Or(a, b) => {
            h.write_u8(16);
            hash_term_alpha(a, alpha, h);
            hash_term_alpha(b, alpha, h);
        }
    }
}

fn cmp_tag(op: CmpOp) -> u8 {
    match op {
        CmpOp::Eq => 1,
        CmpOp::Ne => 2,
        CmpOp::Lt => 3,
        CmpOp::Le => 4,
        CmpOp::Gt => 5,
        CmpOp::Ge => 6,
    }
}

/// 決定論 2 レーン 128bit ストリーミングハッシャ（外部依存ゼロ）。
struct Hasher128 {
    lo: u64,
    hi: u64,
}

impl Hasher128 {
    fn new(seed: u64) -> Self {
        Self {
            lo: splitmix64(seed ^ 0x9E37_79B9_7F4A_7C15),
            hi: splitmix64(seed ^ 0xBF58_476D_1CE4_E5B9),
        }
    }

    fn write_u8(&mut self, b: u8) {
        self.lo = (self.lo ^ u64::from(b)).wrapping_mul(0x100_0000_01B3);
        self.hi = self.hi.rotate_left(7) ^ u64::from(b).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }

    fn write_u32(&mut self, v: u32) {
        self.write_u64(u64::from(v));
    }

    fn write_u64(&mut self, v: u64) {
        self.lo = splitmix64(self.lo ^ v);
        self.hi = splitmix64(self.hi.rotate_left(17) ^ v.wrapping_mul(0x94D0_49BB_1331_11EB));
    }

    fn write_u128(&mut self, v: u128) {
        self.write_u64(v as u64);
        self.write_u64((v >> 64) as u64);
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        self.write_u64(bytes.len() as u64);
        for &b in bytes {
            self.write_u8(b);
        }
    }

    fn finish(self) -> u128 {
        let a = splitmix64(self.lo ^ self.hi.rotate_right(23));
        let b = splitmix64(self.hi ^ a.rotate_left(19));
        (u128::from(b) << 64) | u128::from(a)
    }
}

#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}
