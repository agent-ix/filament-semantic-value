// SPDX-License-Identifier: AGPL-3.0-or-later
//! A debug-only table of structural node identities, written once each.
//!
//! A [`NodeKey`] nests the identities of its operands, so its own `Display`
//! writes a whole subtree. A collection keyed by node identities, formatted
//! key by key, therefore writes every shared subtree once per key that
//! contains it, which is quadratic in package depth. [`NodeTable`] writes
//! each distinct node once, naming its own text segments and referring to
//! each nested node by a table position ([`NodeRef`]); a collection's entries
//! then print only a [`NodeRef`]. The output is complete (no depth or size
//! cap) and linear in the number of distinct nodes and their direct segments.
//!
//! The table is passed explicitly. A type that holds a [`NodeKey`] implements
//! [`DebugWith`], receives the [`DebugTable`] of the formatting call, and
//! writes each key through [`NodeKeyDebug`]; a container passes the same table
//! on to each [`DebugWith`] value it holds, through [`With`]. The outermost
//! value to format opens one table with [`scoped`], so a node shared by many
//! collections of one package is written once for the whole package. No state
//! lives outside the formatting call: there is no thread-local, no `static`
//! and no registry. A value formatted on its own, outside any [`scoped`]
//! call, writes its keys in full. Without `std` there is no table and a key is
//! written in full everywhere. Keys stay complete as data in every case; only
//! this debug text is shared.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::{string::String, vec::Vec};
use core::cell::RefCell;
use core::fmt;

use filament_exact::{NodeKey, NodeKeyView, NodePathIter, PathSegmentView};
use ix_trace_rs::implements;

/// The node table of one formatting call, or the marker that keys are written
/// in full.
pub struct DebugTable {
    table: RefCell<NodeTable>,
    shared: bool,
}

impl DebugTable {
    /// A table that every key written through it joins.
    pub fn shared() -> Self {
        Self {
            table: RefCell::new(NodeTable::new()),
            shared: true,
        }
    }

    /// A marker that writes every key in full.
    pub fn unshared() -> Self {
        Self {
            table: RefCell::new(NodeTable::new()),
            shared: false,
        }
    }

    /// The table of a [`scoped`] call: shared with `std`, otherwise a marker
    /// that writes every key in full.
    fn for_scope() -> Self {
        if cfg!(feature = "std") {
            Self::shared()
        } else {
            Self::unshared()
        }
    }

    /// The contents of the table, as a debug value.
    fn contents(&self) -> TableContents<'_> {
        TableContents(self)
    }
}

struct TableContents<'a>(&'a DebugTable);

impl fmt::Debug for TableContents<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.table.borrow().nodes().fmt(f)
    }
}

/// A value whose debug text writes its node keys into the formatting call's
/// [`DebugTable`].
pub trait DebugWith {
    /// Write `self`, with each node key joining `table`.
    fn fmt_with(&self, f: &mut fmt::Formatter<'_>, table: &DebugTable) -> fmt::Result;
}

impl<T: DebugWith + ?Sized> DebugWith for &T {
    #[implements("FR-140-AC-7")]
    fn fmt_with(&self, f: &mut fmt::Formatter<'_>, table: &DebugTable) -> fmt::Result {
        (**self).fmt_with(f, table)
    }
}

impl<T: DebugWith + ?Sized> DebugWith for Box<T> {
    #[implements("FR-140-AC-7")]
    fn fmt_with(&self, f: &mut fmt::Formatter<'_>, table: &DebugTable) -> fmt::Result {
        (**self).fmt_with(f, table)
    }
}

impl<T: DebugWith + ?Sized> DebugWith for alloc::sync::Arc<T> {
    #[implements("FR-140-AC-7")]
    fn fmt_with(&self, f: &mut fmt::Formatter<'_>, table: &DebugTable) -> fmt::Result {
        (**self).fmt_with(f, table)
    }
}

impl<T: DebugWith> DebugWith for [T] {
    #[implements("FR-140-AC-7")]
    fn fmt_with(&self, f: &mut fmt::Formatter<'_>, table: &DebugTable) -> fmt::Result {
        f.debug_list()
            .entries(self.iter().map(|value| With(value, table)))
            .finish()
    }
}

impl<T: DebugWith> DebugWith for Vec<T> {
    #[implements("FR-140-AC-7")]
    fn fmt_with(&self, f: &mut fmt::Formatter<'_>, table: &DebugTable) -> fmt::Result {
        self.as_slice().fmt_with(f, table)
    }
}

impl<T: DebugWith> DebugWith for Option<T> {
    #[implements("FR-140-AC-7")]
    fn fmt_with(&self, f: &mut fmt::Formatter<'_>, table: &DebugTable) -> fmt::Result {
        fmt::Debug::fmt(&self.as_ref().map(|value| With(value, table)), f)
    }
}

impl<A: DebugWith, B: DebugWith> DebugWith for (A, B) {
    #[implements("FR-140-AC-7")]
    fn fmt_with(&self, f: &mut fmt::Formatter<'_>, table: &DebugTable) -> fmt::Result {
        f.debug_tuple("")
            .field(&With(&self.0, table))
            .field(&With(&self.1, table))
            .finish()
    }
}

impl<A: DebugWith, B: DebugWith, C: DebugWith> DebugWith for (A, B, C) {
    #[implements("FR-140-AC-7")]
    fn fmt_with(&self, f: &mut fmt::Formatter<'_>, table: &DebugTable) -> fmt::Result {
        f.debug_tuple("")
            .field(&With(&self.0, table))
            .field(&With(&self.1, table))
            .field(&With(&self.2, table))
            .finish()
    }
}

/// A [`DebugWith`] value paired with the table it writes into, as a plain
/// [`fmt::Debug`] value.
pub struct With<'a, T: ?Sized>(pub &'a T, pub &'a DebugTable);

impl<T: DebugWith + ?Sized> fmt::Debug for With<'_, T> {
    #[implements("FR-140-AC-7")]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt_with(f, self.1)
    }
}

/// Format `value` with one [`DebugTable`] for every key under it. With `std`
/// this writes `WithNodes { value: .., nodes: {..} }`; without `std` it writes
/// `value` with every key in full.
#[implements("FR-140-AC-1", "FR-140-AC-2")]
pub fn scoped(f: &mut fmt::Formatter<'_>, value: &dyn DebugWith) -> fmt::Result {
    let table = DebugTable::for_scope();
    if !table.shared {
        return value.fmt_with(f, &table);
    }
    f.debug_struct("WithNodes")
        .field("value", &With(value, &table))
        .field("nodes", &table.contents())
        .finish()
}

/// Format `value` on its own: every key is written in full.
#[implements("FR-140-AC-3")]
pub fn standalone<T: DebugWith + ?Sized>(f: &mut fmt::Formatter<'_>, value: &T) -> fmt::Result {
    value.fmt_with(f, &DebugTable::unshared())
}

/// A [`NodeKey`] written as its position in the table it is paired with, or
/// in full when that table is not shared.
pub struct NodeKeyDebug<'a>(pub &'a NodeKey, pub &'a DebugTable);

impl fmt::Debug for NodeKeyDebug<'_> {
    #[implements("FR-140-AC-1", "FR-140-AC-2")]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.1.shared {
            let at = self.1.table.borrow_mut().intern(self.0);
            at.fmt(f)
        } else {
            write_full(f, self.0)
        }
    }
}

/// Write `key` and every node nested in it in full, with an explicit work list
/// so depth does not grow the call stack.
fn write_full(f: &mut fmt::Formatter<'_>, key: &NodeKey) -> fmt::Result {
    let open = |f: &mut fmt::Formatter<'_>, view: NodeKeyView<'_>| {
        write!(f, "NodeKey({}:[", view.package())
    };
    let mut stack = alloc::vec![(key.view().ordinal(), key.view().path())];
    open(f, key.view())?;
    while let Some((ordinal, path)) = stack.last_mut() {
        match path.next() {
            Some(PathSegmentView::Text(text)) => write!(f, "{text:?},")?,
            Some(PathSegmentView::Node(child)) => {
                open(f, child)?;
                stack.push((child.ordinal(), child.path()));
            }
            None => {
                write!(f, "]:{ordinal})")?;
                stack.pop();
                if !stack.is_empty() {
                    f.write_str(",")?;
                }
            }
        }
    }
    Ok(())
}

/// A map keyed by node identities whose values are [`DebugWith`]: each key is
/// written as its position and each value into the same table. `I` is the
/// map's `iter()`.
pub struct NodeValueMap<'t, I>(pub I, pub &'t DebugTable);

impl<'a, I, V> fmt::Debug for NodeValueMap<'_, I>
where
    I: Iterator<Item = (&'a NodeKey, &'a V)> + Clone,
    V: DebugWith + 'a,
{
    #[implements("FR-140-AC-7")]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(
                self.0
                    .clone()
                    .map(|(key, value)| (NodeKeyDebug(key, self.1), With(value, self.1))),
            )
            .finish()
    }
}

/// A slice of [`DebugWith`] values, each written into the table it is paired
/// with.
pub struct Seq<'a, T>(pub &'a [T], pub &'a DebugTable);

impl<T: DebugWith> fmt::Debug for Seq<'_, T> {
    #[implements("FR-140-AC-7")]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|value| With(value, self.1)))
            .finish()
    }
}

/// A map whose values are [`DebugWith`], written into the table they are
/// paired with; the keys are written as ordinary debug values. `I` is the
/// map's `iter()`.
pub struct ValueMap<'t, I>(pub I, pub &'t DebugTable);

impl<'a, I, K, V> fmt::Debug for ValueMap<'_, I>
where
    I: Iterator<Item = (K, &'a V)> + Clone,
    K: fmt::Debug,
    V: DebugWith + 'a,
{
    #[implements("FR-140-AC-7")]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(
                self.0
                    .clone()
                    .map(|(key, value)| (key, With(value, self.1))),
            )
            .finish()
    }
}

/// An optional [`DebugWith`] value, written into the table it is paired with.
pub struct Maybe<'a, T>(pub &'a Option<T>, pub &'a DebugTable);

impl<T: DebugWith> fmt::Debug for Maybe<'_, T> {
    #[implements("FR-140-AC-7")]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.as_ref().map(|value| With(value, self.1)).fmt(f)
    }
}

/// A map keyed by node identities, each key written through [`NodeKeyDebug`].
/// `I` is the map's `iter()`.
pub struct NodeMap<'t, I>(pub I, pub &'t DebugTable);

impl<'a, I, V> fmt::Debug for NodeMap<'_, I>
where
    I: Iterator<Item = (&'a NodeKey, V)> + Clone,
    V: fmt::Debug,
{
    #[implements("FR-140-AC-7")]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(
                self.0
                    .clone()
                    .map(|(key, value)| (NodeKeyDebug(key, self.1), value)),
            )
            .finish()
    }
}

/// A sequence or set of node identities, each written through
/// [`NodeKeyDebug`]. `I` is the collection's `iter()`.
pub struct NodeList<'t, I>(pub I, pub &'t DebugTable);

impl<'a, I> fmt::Debug for NodeList<'_, I>
where
    I: Iterator<Item = &'a NodeKey> + Clone,
{
    #[implements("FR-140-AC-7")]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.clone().map(|key| NodeKeyDebug(key, self.1)))
            .finish()
    }
}

/// The position of one node in a [`NodeTable`], written `#n`.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub struct NodeRef(usize);

impl fmt::Debug for NodeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
enum Segment {
    Text(String),
    Node(NodeRef),
}

/// One node's own package, direct segments and ordinal; nested nodes are
/// named by position.
#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
struct Row {
    package: String,
    segments: Vec<Segment>,
    ordinal: u64,
}

/// A node being read: its view, the segments still to visit and those read.
struct Frame<'a> {
    view: NodeKeyView<'a>,
    package: &'a str,
    ordinal: u64,
    rest: NodePathIter<'a>,
    segments: Vec<Segment>,
}

impl<'a> Frame<'a> {
    fn new(view: NodeKeyView<'a>) -> Self {
        Self {
            view,
            package: view.package(),
            ordinal: view.ordinal(),
            rest: view.path(),
            segments: Vec::new(),
        }
    }
}

/// Every distinct node reachable from the keys interned into it, with its
/// direct segments.
#[derive(Default)]
pub struct NodeTable {
    rows: Vec<Row>,
    /// Node positions by the node's own package, segments and ordinal.
    by_row: BTreeMap<Row, usize>,
    /// Shallow retained identities let repeated nested views stop before descent.
    by_key: BTreeMap<NodeKey, usize>,
    #[cfg(test)]
    expanded: usize,
}

impl NodeTable {
    /// An empty table.
    pub fn new() -> Self {
        Self::default()
    }

    /// The position of `key`, adding it and every node nested in it when not
    /// yet present. Walks with an explicit work list, so depth does not grow
    /// the call stack.
    #[implements("FR-140-AC-4", "FR-140-AC-6")]
    pub fn intern(&mut self, key: &NodeKey) -> NodeRef {
        if let Some(at) = self.by_key.get(key) {
            return NodeRef(*at);
        }
        let mut stack = alloc::vec![Frame::new(key.view())];
        #[cfg(test)]
        {
            self.expanded += 1;
        }
        loop {
            let Some(frame) = stack.last_mut() else {
                unreachable!("the root frame is popped last");
            };
            match frame.rest.next() {
                Some(PathSegmentView::Text(text)) => {
                    frame.segments.push(Segment::Text(text.into()))
                }
                Some(PathSegmentView::Node(child)) => {
                    let retained = child.to_owned();
                    if let Some(at) = self.by_key.get(&retained) {
                        frame.segments.push(Segment::Node(NodeRef(*at)));
                    } else {
                        stack.push(Frame::new(child));
                        #[cfg(test)]
                        {
                            self.expanded += 1;
                        }
                    }
                }
                None => {
                    let Some(done) = stack.pop() else {
                        unreachable!("a frame was just read");
                    };
                    let at = self.position(Row {
                        package: done.package.into(),
                        segments: done.segments,
                        ordinal: done.ordinal,
                    });
                    self.by_key.insert(done.view.to_owned(), at);
                    match stack.last_mut() {
                        Some(parent) => parent.segments.push(Segment::Node(NodeRef(at))),
                        None => return NodeRef(at),
                    }
                }
            }
        }
    }

    #[implements("FR-140-AC-5")]
    fn position(&mut self, row: Row) -> usize {
        if let Some(at) = self.by_row.get(&row) {
            return *at;
        }
        let at = self.rows.len();
        self.by_row.insert(row.clone(), at);
        self.rows.push(row);
        at
    }

    /// The table as a debug value: each node's position and its own package,
    /// segments and ordinal, nested nodes named by position.
    pub fn nodes(&self) -> impl fmt::Debug + '_ {
        Nodes(self)
    }
}

struct Nodes<'a>(&'a NodeTable);

impl fmt::Debug for Nodes<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut map = f.debug_map();
        for (at, row) in self.0.rows.iter().enumerate() {
            map.entry(&NodeRef(at), row);
        }
        map.finish()
    }
}

impl fmt::Debug for Row {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:[", self.package)?;
        for segment in &self.segments {
            match segment {
                Segment::Text(text) => write!(f, "{text:?},")?,
                Segment::Node(node) => write!(f, "{node:?},")?,
            }
        }
        write!(f, "]:{}", self.ordinal)
    }
}

/// Define [`DebugWith`] for a struct from its field list, and `Debug` for it
/// as a value formatted on its own (every key in full). Each field is `plain`
/// (written as an ordinary debug value) or `with` (a [`DebugWith`] value
/// written into the same table).
#[macro_export]
macro_rules! debug_with_struct {
    ($ty:ty, $name:literal { $($field:ident : $kind:ident),* $(,)? }) => {
        impl $crate::node_table::DebugWith for $ty {
            fn fmt_with(
                &self,
                f: &mut ::core::fmt::Formatter<'_>,
                table: &$crate::node_table::DebugTable,
            ) -> ::core::fmt::Result {
                let mut out = f.debug_struct($name);
                $( $crate::debug_with_struct!(@field out, self, table, $field, $kind); )*
                out.finish()
            }
        }

        impl ::core::fmt::Debug for $ty {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                $crate::node_table::standalone(f, self)
            }
        }
    };
    (@field $out:ident, $this:ident, $table:ident, $field:ident, plain) => {
        $out.field(stringify!($field), &$this.$field);
    };
    (@field $out:ident, $this:ident, $table:ident, $field:ident, values) => {
        $out.field(
            stringify!($field),
            &$crate::node_table::ValueMap($this.$field.iter(), $table),
        );
    };
    (@field $out:ident, $this:ident, $table:ident, $field:ident, with) => {
        $out.field(
            stringify!($field),
            &$crate::node_table::With(&$this.$field, $table),
        );
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provenance::OccurrenceKey;
    use crate::test_identity::{node_over, node_parts};
    use alloc::collections::BTreeMap;
    use alloc::sync::Arc;
    use alloc::{format, vec};
    use ix_trace_rs::trace;

    fn key(text: &str, ordinal: u64) -> NodeKey {
        node_parts("pkg", text, ordinal)
    }

    struct Keys(NodeKey, NodeKey);

    impl DebugWith for Keys {
        fn fmt_with(&self, f: &mut fmt::Formatter<'_>, table: &DebugTable) -> fmt::Result {
            f.debug_tuple("")
                .field(&NodeKeyDebug(&self.0, table))
                .field(&NodeKeyDebug(&self.1, table))
                .finish()
        }
    }

    impl fmt::Debug for Keys {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            scoped(f, self)
        }
    }

    /// With `std`, the outermost `scoped` call writes one table and each key as
    /// its position in it; without `std` every key is written in full.
    #[trace("TC-933", "FR-140-AC-1", "FR-140-AC-2")]
    #[test]
    fn scoped_writes_one_table_and_keys_by_position_with_std() {
        let key = key("k", 1);
        let text = format!("{:?}", Keys(key.clone(), key));
        if cfg!(feature = "std") {
            assert_eq!(
                text,
                "WithNodes { value: (#0, #0), nodes: {#0: pkg:[\"k\",]:1} }"
            );
        } else {
            assert_eq!(text, "(NodeKey(pkg:[\"k\",]:1), NodeKey(pkg:[\"k\",]:1))");
        }
    }

    /// A value inside a `scoped` call that does not take the table keeps its
    /// keys complete: the key is written in full, never as an unresolved `#n`.
    #[trace("TC-933", "FR-140-AC-3")]
    #[test]
    fn an_unthreaded_value_inside_a_scope_writes_its_key_in_full() {
        struct Unthreaded(NodeKey);
        impl DebugWith for Unthreaded {
            fn fmt_with(&self, f: &mut fmt::Formatter<'_>, _table: &DebugTable) -> fmt::Result {
                fmt::Debug::fmt(&self.0, f)
            }
        }
        struct Root(Unthreaded);
        impl fmt::Debug for Root {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                scoped(f, &self.0)
            }
        }
        let text = format!("{:?}", Root(Unthreaded(key("k", 1))));
        assert!(
            text.contains("NodeKey { ordinal: 1, direct_segments: 1 }"),
            "{text}"
        );
        assert!(!text.contains("#0"), "{text}");
    }

    /// A value formatted outside any `scoped` call keeps complete keys.
    #[trace("TC-933", "FR-140-AC-3")]
    #[test]
    fn a_standalone_value_writes_complete_keys() {
        let key = key("k", 1);
        let keys = Keys(key.clone(), key);
        struct Alone<'a>(&'a Keys);
        impl fmt::Debug for Alone<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                standalone(f, self.0)
            }
        }
        assert_eq!(
            format!("{:?}", Alone(&keys)),
            "(NodeKey(pkg:[\"k\",]:1), NodeKey(pkg:[\"k\",]:1))"
        );
    }

    /// A chain of `depth` keys over one leaf, each nesting the one before.
    fn chain(depth: u64) -> Vec<NodeKey> {
        let mut keys = Vec::new();
        let mut key = key("leaf", 0);
        for ordinal in 0..depth {
            keys.push(key.clone());
            key = node_over("pkg", "add", key, ordinal);
        }
        keys.push(key);
        keys
    }

    /// A chain of nested nodes written as a collection's keys is linear in the
    /// chain's depth, not quadratic: each doubling at most doubles the text.
    #[cfg(feature = "std")]
    #[trace("TC-933", "FR-140-AC-4")]
    #[test]
    fn a_node_list_of_a_deep_chain_grows_linearly_with_depth() {
        struct Chain(Vec<NodeKey>);
        impl DebugWith for Chain {
            fn fmt_with(&self, f: &mut fmt::Formatter<'_>, table: &DebugTable) -> fmt::Result {
                fmt::Debug::fmt(&NodeList(self.0.iter(), table), f)
            }
        }
        impl fmt::Debug for Chain {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                scoped(f, self)
            }
        }
        let size = |depth| format!("{:?}", Chain(chain(depth))).len();
        let (small, middle, large) = (size(250), size(500), size(1_000));
        assert!(middle < small * 5 / 2, "{small} -> {middle}");
        assert!(large < middle * 5 / 2, "{middle} -> {large}");
    }

    /// Distinct keys that share a package and path keep distinct positions, and
    /// interning either again returns its first position.
    #[trace("TC-933", "FR-140-AC-5")]
    #[test]
    fn distinct_keys_keep_distinct_positions_and_a_repeat_returns_the_first() {
        let (first, second, other_package) =
            (key("k", 1), key("k", 2), node_parts("other", "k", 1));
        let mut table = NodeTable::new();
        let positions = [
            table.intern(&first),
            table.intern(&second),
            table.intern(&other_package),
        ];
        assert_ne!(positions[0], positions[1]);
        assert_ne!(positions[0], positions[2]);
        assert_ne!(positions[1], positions[2]);
        assert_eq!(table.intern(&second), positions[1]);
        assert_eq!(table.intern(&first), positions[0]);
        let text = format!("{:?}", table.nodes());
        assert!(text.contains("pkg:[\"k\",]:1") && text.contains("pkg:[\"k\",]:2"));
        assert!(text.contains("other:[\"k\",]:1"));
    }

    #[trace("TC-933", "FR-140-AC-6")]
    #[test]
    fn a_deep_key_interns_on_a_small_stack_one_entry_per_node() {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(|| {
                let keys = chain(100_000);
                let mut table = NodeTable::new();
                for key in &keys {
                    table.intern(key);
                }
                assert_eq!(table.rows.len(), 100_001);
                assert_eq!(
                    table.expanded, 100_001,
                    "each distinct node is expanded once"
                );
                assert_eq!(table.intern(keys.last().unwrap()).0, 100_000);
                assert_eq!(table.expanded, 100_001, "repeated root is a memo hit");
            })
            .expect("the thread starts")
            .join()
            .expect("interning does not overflow the stack");
    }

    /// One node key that writes itself through the table.
    #[derive(Clone)]
    struct Key(NodeKey);

    impl DebugWith for Key {
        fn fmt_with(&self, f: &mut fmt::Formatter<'_>, table: &DebugTable) -> fmt::Result {
            fmt::Debug::fmt(&NodeKeyDebug(&self.0, table), f)
        }
    }

    struct Held {
        n: u32,
        key: Key,
        many: BTreeMap<u32, Key>,
    }

    crate::debug_with_struct!(Held, "Held" { n: plain, key: with, many: values });

    fn held() -> Held {
        let one = Key(key("k", 1));
        Held {
            n: 7,
            key: one.clone(),
            many: BTreeMap::from([(1, one)]),
        }
    }

    #[trace("TC-933", "FR-140-AC-7")]
    #[test]
    fn every_container_writes_the_key_at_one_table_position() {
        struct Containers;
        impl DebugWith for Containers {
            fn fmt_with(&self, f: &mut fmt::Formatter<'_>, table: &DebugTable) -> fmt::Result {
                let one = Key(key("k", 1));
                let node = &one.0;
                let many = vec![one.clone(), one.clone()];
                let some = Some(one.clone());
                let map = BTreeMap::from([(1_u32, one.clone())]);
                let keyed = BTreeMap::from([(node.clone(), one.clone())]);
                let numbered = BTreeMap::from([(node.clone(), 7_u32)]);
                f.debug_list()
                    .entry(&With(&&one, table))
                    .entry(&With(&Box::new(one.clone()), table))
                    .entry(&With(&Arc::new(one.clone()), table))
                    .entry(&With(&many, table))
                    .entry(&With(&some, table))
                    .entry(&With(&(one.clone(), one.clone()), table))
                    .entry(&With(&(one.clone(), one.clone(), one.clone()), table))
                    .entry(&Seq(&many, table))
                    .entry(&Maybe(&some, table))
                    .entry(&ValueMap(map.iter(), table))
                    .entry(&NodeValueMap(keyed.iter(), table))
                    .entry(&NodeMap(numbered.iter(), table))
                    .entry(&NodeList(core::iter::once(node), table))
                    .entry(&With(&held(), table))
                    .finish()
            }
        }
        struct Root;
        impl fmt::Debug for Root {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                Containers.fmt_with(f, &DebugTable::shared())
            }
        }
        assert_eq!(
            format!("{Root:?}"),
            "[#0, #0, #0, [#0, #0], Some(#0), (#0, #0), (#0, #0, #0), [#0, #0], Some(#0), \
             {1: #0}, {#0: #0}, {#0: 7}, [#0], Held { n: 7, key: #0, many: {1: #0} }]"
        );
    }

    #[trace("TC-933", "FR-140-AC-8")]
    #[test]
    fn a_macro_struct_on_its_own_writes_complete_keys_in_field_order() {
        assert_eq!(
            format!("{:?}", held()),
            "Held { n: 7, key: NodeKey(pkg:[\"k\",]:1), \
             many: {1: NodeKey(pkg:[\"k\",]:1)} }"
        );
    }

    #[trace("TC-933", "FR-140-AC-9")]
    #[test]
    fn an_occurrence_key_writes_its_node_through_the_table() {
        struct Under(OccurrenceKey, DebugTable);
        impl fmt::Debug for Under {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt_with(f, &self.1)
            }
        }
        let (bounds, storage) = (
            filament_exact::Bounds::new(
                filament_exact::ValueLimits {
                    integer_bits: 1024,
                    decimal_digits: 1024,
                    scale_expansion: 1024,
                    text_input_bytes: 1024,
                    text_scalars: 1024,
                    normalized_scalars: 1024,
                    unit_edges: 1024,
                    value_occurrences: 1024,
                },
                filament_exact::Cancel::new(),
            ),
            filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 20),
        );
        let occurrence = OccurrenceKey::declaration(key("k", 1), &bounds, &storage).unwrap();
        let origin = format!("{:?}", occurrence.origin());
        let plain = format!("OccurrenceKey {{ node: NodeKey(pkg:[\"k\",]:1), origin: {origin} }}");
        assert_eq!(
            format!("{:?}", Under(occurrence.clone(), DebugTable::shared())),
            format!("OccurrenceKey {{ node: #0, origin: {origin} }}")
        );
        assert_eq!(
            format!("{:?}", Under(occurrence, DebugTable::unshared())),
            plain
        );
    }
}
