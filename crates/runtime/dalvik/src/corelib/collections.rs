//! `ArrayList`, `HashMap`, `HashSet`, `Collections` and `Arrays`.
//!
//! `keySet`, `values` and `entrySet` return snapshots, not live views, and
//! iterators do not detect concurrent modification.

use super::{Methods, OBJECT, class, lang::show};
use crate::heap::{Array, Kind, Node, Payload, Ref};
use crate::text;
use crate::vm::{ACC_STATIC as S, ClassDecl, Vm, VmResult, wide};
use alloc::vec::Vec;

const LIST: &str = "Ljava/util/ArrayList;";

impl Vm {
    /// Elements of a list, set or map-backed set.
    pub fn list(&mut self, at: Ref) -> VmResult<Vec<Ref>> {
        match &self.object(at)?.payload {
            Payload::List(items) => Ok(items.clone()),
            Payload::Map(buckets, _) => Ok(buckets.iter().flatten().map(|n| n.key).collect()),
            _ => Err(self.throw(
                "Ljava/lang/UnsupportedOperationException;",
                "not a collection",
            )),
        }
    }

    pub fn list_mut(&mut self, at: Ref) -> VmResult<&mut Vec<Ref>> {
        if !matches!(self.object(at)?.payload, Payload::List(_)) {
            return Err(self.null("list"));
        }
        self.heap.grew(8);
        match &mut self.object(at)?.payload {
            Payload::List(items) => Ok(items),
            _ => Err(crate::vm::Trap::Exit(134)),
        }
    }

    pub fn new_list(&mut self, class: &str, items: Vec<Ref>) -> VmResult<Ref> {
        for at in &items {
            self.pin(*at);
        }
        let class = self.class(class)?;
        self.heap.grew(items.len() * 4);
        self.alloc(class, 0, Payload::List(items))
    }

    fn position(&mut self, items: &[Ref], want: Ref) -> VmResult<Option<usize>> {
        for (i, at) in items.iter().enumerate() {
            if self.equals(want, *at)? {
                return Ok(Some(i));
            }
        }
        Ok(None)
    }

    fn join(&mut self, open: &str, items: &[Ref], close: &str) -> VmResult<u64> {
        let mut out = text::utf16(open);
        for (i, at) in items.iter().enumerate() {
            if i > 0 {
                out.extend(text::utf16(", "));
            }
            out.extend(self.to_java_string(*at)?);
        }
        out.extend(text::utf16(close));
        Ok(self.string16(&out)? as u64)
    }
}

/// Bounds-check `index` against the list in `a[0]`.
fn at(vm: &mut Vm, a: &[u32], index: u32) -> VmResult<usize> {
    let len = vm.list_mut(a[0])?.len();
    if (index as usize) < len {
        Ok(index as usize)
    } else {
        Err(vm.index_error(index as i32, len))
    }
}

fn add_all(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    let items = vm.list(a[1])?;
    let added = !items.is_empty();
    vm.list_mut(a[0])?.extend(items);
    Ok(added as u64)
}

fn iterator(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    let class = vm.class("Lrosp/Iterator;")?;
    Ok(vm.alloc(
        class,
        0,
        Payload::Iter {
            list: a[0],
            next: 0,
        },
    )? as u64)
}

const LIST_METHODS: Methods = &[
    ("<init>()V", 0, |_, _| Ok(0)),
    ("<init>(I)V", 0, |_, _| Ok(0)),
    ("<init>(Ljava/util/Collection;)V", 0, add_all),
    ("size()I", 0, |vm, a| Ok(vm.list(a[0])?.len() as u64)),
    (
        "isEmpty()Z",
        0,
        |vm, a| Ok(vm.list(a[0])?.is_empty() as u64),
    ),
    ("add(Ljava/lang/Object;)Z", 0, |vm, a| {
        vm.list_mut(a[0])?.push(a[1]);
        Ok(1)
    }),
    ("add(ILjava/lang/Object;)V", 0, |vm, a| {
        let len = vm.list_mut(a[0])?.len();
        if a[1] as usize > len {
            return Err(vm.index_error(a[1] as i32, len));
        }
        vm.list_mut(a[0])?.insert(a[1] as usize, a[2]);
        Ok(0)
    }),
    ("addAll(Ljava/util/Collection;)Z", 0, add_all),
    ("get(I)Ljava/lang/Object;", 0, |vm, a| {
        let i = at(vm, a, a[1])?;
        Ok(vm.list_mut(a[0])?[i] as u64)
    }),
    ("set(ILjava/lang/Object;)Ljava/lang/Object;", 0, |vm, a| {
        let i = at(vm, a, a[1])?;
        Ok(core::mem::replace(&mut vm.list_mut(a[0])?[i], a[2]) as u64)
    }),
    ("remove(I)Ljava/lang/Object;", 0, |vm, a| {
        let i = at(vm, a, a[1])?;
        Ok(vm.list_mut(a[0])?.remove(i) as u64)
    }),
    ("remove(Ljava/lang/Object;)Z", 0, |vm, a| {
        let items = vm.list(a[0])?;
        let found = vm.position(&items, a[1])?;
        if let Some(i) = found {
            vm.list_mut(a[0])?.remove(i);
        }
        Ok(found.is_some() as u64)
    }),
    ("clear()V", 0, |vm, a| {
        vm.list_mut(a[0])?.clear();
        Ok(0)
    }),
    ("contains(Ljava/lang/Object;)Z", 0, |vm, a| {
        let items = vm.list(a[0])?;
        Ok(vm.position(&items, a[1])?.is_some() as u64)
    }),
    ("indexOf(Ljava/lang/Object;)I", 0, |vm, a| {
        let items = vm.list(a[0])?;
        Ok(vm.position(&items, a[1])?.map_or(-1, |i| i as i32) as u32 as u64)
    }),
    ("iterator()Ljava/util/Iterator;", 0, iterator),
    ("toArray()[Ljava/lang/Object;", 0, |vm, a| {
        let items = vm.list(a[0])?;
        Ok(vm.ref_array("[Ljava/lang/Object;", items)? as u64)
    }),
    (
        "toArray([Ljava/lang/Object;)[Ljava/lang/Object;",
        0,
        |vm, a| {
            let items = vm.list(a[0])?;
            let class = vm.object(a[1])?.class;
            Ok(vm.alloc(class, 0, Payload::Array(Array::Ref(items.into())))? as u64)
        },
    ),
    ("toString()Ljava/lang/String;", 0, |vm, a| {
        let items = vm.list(a[0])?;
        vm.join("[", &items, "]")
    }),
    ("hashCode()I", 0, |vm, a| {
        let mut hash = 1i32;
        for item in vm.list(a[0])? {
            hash = hash.wrapping_mul(31).wrapping_add(vm.hash_code(item)?);
        }
        Ok(hash as u32 as u64)
    }),
    ("equals(Ljava/lang/Object;)Z", 0, |vm, a| {
        if !vm.is_instance(a[1], "Ljava/util/List;")? {
            return Ok(0);
        }
        let (x, y) = (vm.list(a[0])?, vm.list(a[1])?);
        if x.len() != y.len() {
            return Ok(0);
        }
        for (p, q) in x.into_iter().zip(y) {
            if !vm.equals(p, q)? {
                return Ok(0);
            }
        }
        Ok(1)
    }),
];

pub const ARRAY_LIST: ClassDecl = class(
    LIST,
    OBJECT,
    &["Ljava/util/List;"],
    Kind::List,
    LIST_METHODS,
);

pub const SNAPSHOT_SET: ClassDecl = class(
    "Lrosp/SnapshotSet;",
    LIST,
    &["Ljava/util/Set;"],
    Kind::List,
    &[],
);

pub const ITERATOR: ClassDecl = class(
    "Lrosp/Iterator;",
    OBJECT,
    &["Ljava/util/Iterator;"],
    Kind::Iter,
    &[
        ("hasNext()Z", 0, |vm, a| {
            let Payload::Iter { list, next } = vm.object(a[0])?.payload else {
                return Ok(0);
            };
            Ok((next < vm.list(list)?.len()) as u64)
        }),
        ("next()Ljava/lang/Object;", 0, |vm, a| {
            let Payload::Iter { list, next } = vm.object(a[0])?.payload else {
                return Ok(0);
            };
            let Some(item) = vm.list(list)?.get(next).copied() else {
                return Err(vm.throw("Ljava/util/NoSuchElementException;", ""));
            };
            vm.object(a[0])?.payload = Payload::Iter {
                list,
                next: next + 1,
            };
            Ok(item as u64)
        }),
        ("remove()V", 0, |vm, a| {
            let Payload::Iter { list, next } = vm.object(a[0])?.payload else {
                return Ok(0);
            };
            if next == 0 || next > vm.list_mut(list)?.len() {
                return Err(vm.throw("Ljava/lang/IllegalStateException;", "remove"));
            }
            vm.list_mut(list)?.remove(next - 1);
            vm.object(a[0])?.payload = Payload::Iter {
                list,
                next: next - 1,
            };
            Ok(0)
        }),
    ],
);

pub const ENTRY: ClassDecl = ClassDecl {
    fields: &[("key", OBJECT), ("value", OBJECT)],
    ..class(
        "Lrosp/Entry;",
        OBJECT,
        &["Ljava/util/Map$Entry;"],
        Kind::Plain,
        &[
            ("getKey()Ljava/lang/Object;", 0, |vm, a| {
                vm.field(a[0], "key")
            }),
            ("getValue()Ljava/lang/Object;", 0, |vm, a| {
                vm.field(a[0], "value")
            }),
            ("toString()Ljava/lang/String;", 0, |vm, a| {
                let (k, v) = (vm.field(a[0], "key")?, vm.field(a[0], "value")?);
                let mut s = vm.to_java_string(k as Ref)?;
                s.push(b'=' as u16);
                s.extend(vm.to_java_string(v as Ref)?);
                Ok(vm.string16(&s)? as u64)
            }),
        ],
    )
};

fn spread(hash: i32) -> i32 {
    hash ^ (hash as u32 >> 16) as i32
}

/// Bucket and position of a key.
fn locate(vm: &mut Vm, map: Ref, key: Ref) -> VmResult<(i32, usize, Option<usize>)> {
    let hash = spread(vm.hash_code(key)?);
    let Payload::Map(buckets, _) = &vm.object(map)?.payload else {
        return Err(vm.null("map"));
    };
    if buckets.is_empty() {
        return Ok((hash, 0, None));
    }
    let bucket = hash as usize & (buckets.len() - 1);
    for (i, node) in buckets[bucket].clone().into_iter().enumerate() {
        if node.hash == hash && vm.equals(key, node.key)? {
            return Ok((hash, bucket, Some(i)));
        }
    }
    Ok((hash, bucket, None))
}

/// Insert or replace. Returns the previous value and whether the key existed.
fn put(vm: &mut Vm, map: Ref, key: Ref, value: Ref) -> VmResult<(Ref, bool)> {
    let (hash, mut bucket, found) = locate(vm, map, key)?;
    vm.heap.grew(12);
    let Payload::Map(buckets, size) = &mut vm.object(map)?.payload else {
        return Ok((0, false));
    };
    if let Some(i) = found {
        return Ok((
            core::mem::replace(&mut buckets[bucket][i].value, value),
            true,
        ));
    }
    if buckets.is_empty() {
        buckets.resize(16, Vec::new());
        bucket = hash as usize & 15;
    }
    buckets[bucket].push(Node { hash, key, value });
    *size += 1;
    if *size > buckets.len() / 4 * 3 {
        let mut larger = alloc::vec![Vec::new(); buckets.len() * 2];
        for node in buckets.drain(..).flatten() {
            let bucket = node.hash as usize & (larger.len() - 1);
            larger[bucket].push(node);
        }
        *buckets = larger;
    }
    Ok((0, false))
}

fn remove(vm: &mut Vm, map: Ref, key: Ref) -> VmResult<Option<Node>> {
    let (_, bucket, found) = locate(vm, map, key)?;
    let Payload::Map(buckets, size) = &mut vm.object(map)?.payload else {
        return Ok(None);
    };
    Ok(found.map(|i| {
        *size -= 1;
        buckets[bucket].remove(i)
    }))
}

fn nodes(vm: &mut Vm, map: Ref) -> VmResult<Vec<Node>> {
    match &vm.object(map)?.payload {
        Payload::Map(buckets, _) => Ok(buckets.iter().flatten().copied().collect()),
        _ => Err(vm.null("map")),
    }
}

fn map_size(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    Ok(nodes(vm, a[0])?.len() as u64)
}

fn entries(vm: &mut Vm, map: Ref) -> VmResult<Vec<Ref>> {
    let class = vm.class("Lrosp/Entry;")?;
    nodes(vm, map)?
        .into_iter()
        .map(|n| {
            let entry = vm.instance(class)?;
            vm.pin(entry);
            vm.object(entry)?.fields = [n.key as u64, n.value as u64].into();
            Ok(entry)
        })
        .collect()
}

fn map_clear(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    vm.object(a[0])?.payload = Payload::new(Kind::Map);
    Ok(0)
}

fn contains_key(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    Ok(locate(vm, a[0], a[1])?.2.is_some() as u64)
}

pub const HASH_MAP: ClassDecl = class(
    "Ljava/util/HashMap;",
    OBJECT,
    &["Ljava/util/Map;"],
    Kind::Map,
    &[
        ("<init>()V", 0, |_, _| Ok(0)),
        ("<init>(I)V", 0, |_, _| Ok(0)),
        ("size()I", 0, map_size),
        ("isEmpty()Z", 0, |vm, a| Ok((map_size(vm, a)? == 0) as u64)),
        ("clear()V", 0, map_clear),
        ("containsKey(Ljava/lang/Object;)Z", 0, contains_key),
        ("get(Ljava/lang/Object;)Ljava/lang/Object;", 0, |vm, a| {
            let (_, bucket, found) = locate(vm, a[0], a[1])?;
            match (&vm.object(a[0])?.payload, found) {
                (Payload::Map(b, _), Some(i)) => Ok(b[bucket][i].value as u64),
                _ => Ok(0),
            }
        }),
        (
            "put(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
            0,
            |vm, a| Ok(put(vm, a[0], a[1], a[2])?.0 as u64),
        ),
        (
            "remove(Ljava/lang/Object;)Ljava/lang/Object;",
            0,
            |vm, a| Ok(remove(vm, a[0], a[1])?.map_or(0, |n| n.value) as u64),
        ),
        ("keySet()Ljava/util/Set;", 0, |vm, a| {
            let keys = nodes(vm, a[0])?.iter().map(|n| n.key).collect();
            Ok(vm.new_list("Lrosp/SnapshotSet;", keys)? as u64)
        }),
        ("values()Ljava/util/Collection;", 0, |vm, a| {
            let values = nodes(vm, a[0])?.iter().map(|n| n.value).collect();
            Ok(vm.new_list(LIST, values)? as u64)
        }),
        ("entrySet()Ljava/util/Set;", 0, |vm, a| {
            let entries = entries(vm, a[0])?;
            Ok(vm.new_list("Lrosp/SnapshotSet;", entries)? as u64)
        }),
        ("toString()Ljava/lang/String;", 0, |vm, a| {
            let entries = entries(vm, a[0])?;
            vm.join("{", &entries, "}")
        }),
    ],
);

pub const HASH_SET: ClassDecl = class(
    "Ljava/util/HashSet;",
    OBJECT,
    &["Ljava/util/Set;"],
    Kind::Map,
    &[
        ("<init>()V", 0, |_, _| Ok(0)),
        ("size()I", 0, map_size),
        ("isEmpty()Z", 0, |vm, a| Ok((map_size(vm, a)? == 0) as u64)),
        ("clear()V", 0, map_clear),
        ("contains(Ljava/lang/Object;)Z", 0, contains_key),
        ("add(Ljava/lang/Object;)Z", 0, |vm, a| {
            Ok(!put(vm, a[0], a[1], 0)?.1 as u64)
        }),
        ("remove(Ljava/lang/Object;)Z", 0, |vm, a| {
            Ok(remove(vm, a[0], a[1])?.is_some() as u64)
        }),
        ("iterator()Ljava/util/Iterator;", 0, |vm, a| {
            let items = vm.list(a[0])?;
            let list = vm.new_list(LIST, items)?;
            iterator(vm, &[list])
        }),
        ("toString()Ljava/lang/String;", 0, |vm, a| {
            let items = vm.list(a[0])?;
            vm.join("[", &items, "]")
        }),
    ],
);

fn sort_list(vm: &mut Vm, list: Ref, comparator: Ref) -> VmResult<u64> {
    let items = vm.list(list)?;
    *vm.list_mut(list)? = vm.sort(items, comparator)?;
    Ok(0)
}

pub const COLLECTIONS: ClassDecl = class(
    "Ljava/util/Collections;",
    OBJECT,
    &[],
    Kind::Plain,
    &[
        ("sort(Ljava/util/List;)V", S, |vm, a| sort_list(vm, a[0], 0)),
        (
            "sort(Ljava/util/List;Ljava/util/Comparator;)V",
            S,
            |vm, a| sort_list(vm, a[0], a[1]),
        ),
        ("reverse(Ljava/util/List;)V", S, |vm, a| {
            vm.list_mut(a[0])?.reverse();
            Ok(0)
        }),
    ],
);

fn array(vm: &mut Vm, at: Ref) -> VmResult<Array> {
    match &vm.object(at)?.payload {
        Payload::Array(array) => Ok(array.clone()),
        _ => Err(vm.null("array")),
    }
}

fn array_string(vm: &mut Vm, desc: u8, at: Ref) -> VmResult<u64> {
    if at == 0 {
        return Ok(vm.string("null")? as u64);
    }
    let array = array(vm, at)?;
    let mut out = text::utf16("[");
    for i in 0..array.len() {
        if i > 0 {
            out.extend(text::utf16(", "));
        }
        let v = array.get(i).unwrap_or(0);
        out.extend(show(vm, desc, &[v as u32, (v >> 32) as u32])?);
    }
    out.push(b']' as u16);
    Ok(vm.string16(&out)? as u64)
}

fn array_sort(vm: &mut Vm, desc: u8, at: Ref) -> VmResult<u64> {
    let mut array = array(vm, at)?;
    match &mut array {
        Array::Byte(v) => v.sort_unstable(),
        Array::Short(v) => v.sort_unstable(),
        Array::Char(v) => v.sort_unstable(),
        Array::Word(v) if desc == b'F' => {
            v.sort_unstable_by(|a, b| f32::from_bits(*a).total_cmp(&f32::from_bits(*b)))
        }
        Array::Word(v) => v.sort_unstable_by_key(|v| *v as i32),
        Array::Wide(v) if desc == b'D' => {
            v.sort_unstable_by(|a, b| f64::from_bits(*a).total_cmp(&f64::from_bits(*b)))
        }
        Array::Wide(v) => v.sort_unstable_by_key(|v| *v as i64),
        Array::Ref(v) => *v = vm.sort(v.to_vec(), 0)?.into(),
        Array::Boolean(_) => {}
    }
    vm.object(at)?.payload = Payload::Array(array);
    Ok(0)
}

fn fill(vm: &mut Vm, at: Ref, value: u64) -> VmResult<u64> {
    let mut array = array(vm, at)?;
    for i in 0..array.len() {
        array.set(i, value);
    }
    vm.object(at)?.payload = Payload::Array(array);
    Ok(0)
}

macro_rules! arrays {
    ($($desc:literal $kind:literal),*; $($extra:tt)*) => {
        &[
            $((concat!("toString([", $desc, ")Ljava/lang/String;"), S, |vm, a| {
                array_string(vm, $kind, a[0])
            }),
            (concat!("sort([", $desc, ")V"), S, |vm, a| array_sort(vm, $kind, a[0])),
            (concat!("fill([", $desc, $desc, ")V"), S, |vm, a| {
                fill(vm, a[0], wide(a[1], a.get(2).copied().unwrap_or(0)))
            }),)*
            $($extra)*
        ]
    };
}

pub const ARRAYS: ClassDecl = {
    const M: Methods = arrays!(
        "Z" b'Z', "B" b'B', "C" b'C', "S" b'S', "I" b'I', "J" b'J', "F" b'F', "D" b'D',
        "Ljava/lang/Object;" b'L';
        ("asList([Ljava/lang/Object;)Ljava/util/List;", S, |vm, a| {
            let Array::Ref(items) = array(vm, a[0])? else {
                return Err(vm.null("array"));
            };
            Ok(vm.new_list(LIST, items.to_vec())? as u64)
        }),
        ("equals([I[I)Z", S, |vm, a| Ok((array(vm, a[0])? == array(vm, a[1])?) as u64)),
        ("equals([B[B)Z", S, |vm, a| Ok((array(vm, a[0])? == array(vm, a[1])?) as u64)),
    );
    class("Ljava/util/Arrays;", OBJECT, &[], Kind::Plain, M)
};
