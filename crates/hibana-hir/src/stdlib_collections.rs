//! 埋め込み永続コレクション標準ライブラリ（`std::collections`、`std` にも自動再エクスポート）。

pub const STD_COLLECTIONS_SOURCE: &str = r#"
use std -> { Option, Pair, Eq, Display }

pub struct Map<K, V> {
    entries: Vec<Pair<K, V>>,
}

pub struct Set<K> {
    items: Vec<K>,
}

pub fn Map::empty<K, V>() -> Map<K, V>[r -> len(r) == 0] with {} {
    let es: Vec<Pair<K, V>> = []
    Map { entries: es }
}

pub fn Map::len<K, V>(m: Map<K, V>) -> int[n -> n >= 0 && n == len(m)] with {} {
    len(m.entries)
}

pub fn Map::is_empty<K, V>(m: Map<K, V>) -> bool[b -> b == (len(m) == 0)] with {} {
    len(m.entries) == 0
}

pub fn Map::get<K: Eq, V>(m: Map<K, V>, key: K) -> Option<V> with {} {
    for p in m.entries {
        if p.first.eq(key) {
            return Some(p.second)
        }
    }
    None
}

pub fn Map::contains_key<K: Eq, V>(m: Map<K, V>, key: K) -> bool[b -> !b || len(m) > 0] with {} {
    for p in m.entries {
        if p.first.eq(key) {
            return true
        }
    }
    false
}

pub fn Map::insert<K: Eq, V>(m: Map<K, V>, key: K, val: V) -> Map<K, V>[r -> (len(m) > 0 && len(r) == len(m)) || len(r) == len(m) + 1] with {} {
    let mut i: int[k -> k >= 0] = 0
    while i < len(m.entries) {
        let p = m.entries[i]
        if p.first.eq(key) {
            let next = set_at(m.entries, i, Pair { first: key, second: val })
            return Map { entries: next }
        }
        i = i + 1
    }
    Map {
        entries: push(m.entries, Pair { first: key, second: val }),
    }
}

pub fn Map::remove<K: Eq, V>(m: Map<K, V>, key: K) -> Map<K, V>[r -> len(r) <= len(m)] with {} {
    let mut out: Vec<Pair<K, V>> = []
    let mut found = false
    for p in m.entries {
        if p.first.eq(key) {
            found = true
        } else {
            out = push(out, p)
        }
    }
    if !found {
        return m
    }
    Map { entries: out }
}

pub fn Map::keys<K, V>(m: Map<K, V>) -> Vec<K>[r -> len(r) == len(m)] with {} {
    let mut out: Vec<K> = []
    for p in m.entries {
        out = push(out, p.first)
    }
    out
}

pub fn Map::values<K, V>(m: Map<K, V>) -> Vec<V>[r -> len(r) == len(m)] with {} {
    let mut out: Vec<V> = []
    for p in m.entries {
        out = push(out, p.second)
    }
    out
}

pub fn Map::entries<K, V>(m: Map<K, V>) -> Vec<Pair<K, V>>[r -> len(r) == len(m)] with {} {
    m.entries
}

pub fn Map::from_entries<K: Eq, V>(xs: Vec<Pair<K, V>>) -> Map<K, V> with {} {
    let mut m = Map::empty<K, V>()
    for p in xs {
        m = Map::insert(m, p.first, p.second)
    }
    m
}

impl<K: Eq, V: Eq> Eq for Map<K, V> {
    fn eq(self, other: Map<K, V>) -> bool {
        if len(self.entries) != len(other.entries) {
            return false
        }
        for p in self.entries {
            match Map::get(other, p.first) {
                Some(v2) -> {
                    if !p.second.eq(v2) {
                        return false
                    }
                },
                None -> return false,
            }
        }
        true
    }
}

impl<K: Display, V: Display> Display for Map<K, V> {
    fn to_string(self) -> String {
        let mut out = '{'
        let mut i: int[k -> k >= 0] = 0
        while i < len(self.entries) {
            if i > 0 {
                out = out + ', '
            }
            let p = self.entries[i]
            out = out + p.first.to_string() + ': ' + p.second.to_string()
            i = i + 1
        }
        out + '}'
    }
}

pub fn Set::empty<K>() -> Set<K>[r -> len(r) == 0] with {} {
    let xs: Vec<K> = []
    Set { items: xs }
}

pub fn Set::len<K>(s: Set<K>) -> int[n -> n >= 0 && n == len(s)] with {} {
    len(s.items)
}

pub fn Set::is_empty<K>(s: Set<K>) -> bool[b -> b == (len(s) == 0)] with {} {
    len(s.items) == 0
}

pub fn Set::contains<K: Eq>(s: Set<K>, item: K) -> bool[b -> !b || len(s) > 0] with {} {
    for x in s.items {
        if x.eq(item) {
            return true
        }
    }
    false
}

pub fn Set::insert<K: Eq>(s: Set<K>, item: K) -> Set<K>[r -> (len(s) > 0 && len(r) == len(s)) || len(r) == len(s) + 1] with {} {
    if Set::contains(s, item) {
        return s
    }
    Set {
        items: push(s.items, item),
    }
}

pub fn Set::remove<K: Eq>(s: Set<K>, item: K) -> Set<K>[r -> len(r) <= len(s)] with {} {
    let mut out: Vec<K> = []
    let mut found = false
    for x in s.items {
        if x.eq(item) {
            found = true
        } else {
            out = push(out, x)
        }
    }
    if !found {
        return s
    }
    Set { items: out }
}

pub fn Set::values<K>(s: Set<K>) -> Vec<K>[r -> len(r) == len(s)] with {} {
    s.items
}

pub fn Set::to_vec<K>(s: Set<K>) -> Vec<K>[r -> len(r) == len(s)] with {} {
    s.items
}

pub fn Set::from_vec<K: Eq>(xs: Vec<K>) -> Set<K> with {} {
    let mut s = Set::empty<K>()
    for x in xs {
        s = Set::insert(s, x)
    }
    s
}

impl<K: Eq> Eq for Set<K> {
    fn eq(self, other: Set<K>) -> bool {
        if len(self.items) != len(other.items) {
            return false
        }
        for x in self.items {
            if !Set::contains(other, x) {
                return false
            }
        }
        true
    }
}

impl<K: Display> Display for Set<K> {
    fn to_string(self) -> String {
        let mut out = 'Set('
        let mut i: int[k -> k >= 0] = 0
        while i < len(self.items) {
            if i > 0 {
                out = out + ', '
            }
            out = out + self.items[i].to_string()
            i = i + 1
        }
        out + ')'
    }
}
"#;
