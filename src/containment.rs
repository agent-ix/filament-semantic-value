// SPDX-License-Identifier: AGPL-3.0-or-later
//! QSpec FR-143 finite-value construction from a containment graph.
//!
//! A [`ValueGraph`] names constructor nodes whose slots may contain other
//! nodes. Building a root admits nodes bottom-up: a node reached twice becomes
//! one shared immutable value (a DAG), and a containment back-edge refuses at
//! the node that closes the cycle. Sharing never creates object identity.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::declaration::{
    Component, ConstructionCause, ConstructionError, ConstructionRefusal, TypeEnvironment,
};
use filament_exact::{Bounds, FieldValue, NodeKey, Stop, StorageBudget, Value, VariantId};

/// A graph-local node name.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct GraphNodeId(pub u64);

/// One slot of a graph node.
#[derive(Debug)]
pub enum GraphSlot {
    /// An already completed value.
    Value(Value),
    /// The value built from another graph node.
    Node(GraphNodeId),
    /// Explicit absence.
    Absent,
    /// Explicit `null`.
    Null,
}

/// A constructor node.
#[derive(Debug)]
pub enum GraphNode {
    /// A record of `declaration`.
    Record {
        /// The record declaration.
        declaration: NodeKey,
        /// Supplied fields by name.
        fields: Vec<(String, GraphSlot)>,
    },
    /// One union member of `declaration`, resolved by its supplied member key.
    Union {
        /// The union declaration.
        declaration: NodeKey,
        /// The active member's verified key bytes.
        variant: VariantId,
        /// Supplied payload positions.
        positions: Vec<GraphSlot>,
    },
    /// A tuple of `declaration`.
    Tuple {
        /// The tuple declaration.
        declaration: NodeKey,
        /// Supplied positions.
        positions: Vec<GraphSlot>,
    },
}

impl GraphNode {
    fn children(&self) -> impl Iterator<Item = GraphNodeId> + '_ {
        let slots: Box<dyn Iterator<Item = &GraphSlot>> = match self {
            Self::Record { fields, .. } => Box::new(fields.iter().map(|(_, slot)| slot)),
            Self::Tuple { positions, .. } | Self::Union { positions, .. } => {
                Box::new(positions.iter())
            }
        };
        slots.filter_map(|slot| match slot {
            GraphSlot::Node(id) => Some(*id),
            GraphSlot::Value(_) | GraphSlot::Absent | GraphSlot::Null => None,
        })
    }
}

/// A named containment graph.
#[derive(Debug, Default)]
pub struct ValueGraph {
    nodes: BTreeMap<GraphNodeId, GraphNode>,
}

/// A graph construction refusal at its originating node.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("value graph refused at node {node:?}: {cause:?}")]
pub struct GraphRefusal {
    /// The originating node.
    pub node: GraphNodeId,
    /// The typed cause.
    pub cause: GraphCause,
}

/// The typed cause of a [`GraphRefusal`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GraphCause {
    /// Two nodes share one name.
    DuplicateNode,
    /// A slot or the root names no node.
    UnknownNode,
    /// This node contains itself through value containment.
    ContainmentCycle,
    /// The node's constructor refuses.
    Construction(ConstructionRefusal),
}

impl ValueGraph {
    /// A graph from named nodes.
    pub fn new(
        nodes: impl IntoIterator<Item = (GraphNodeId, GraphNode)>,
    ) -> Result<Self, GraphRefusal> {
        let mut admitted = BTreeMap::new();
        for (id, node) in nodes {
            if admitted.insert(id, node).is_some() {
                return Err(GraphRefusal {
                    node: id,
                    cause: GraphCause::DuplicateNode,
                });
            }
        }
        Ok(Self { nodes: admitted })
    }
}

/// Why building a graph produced no value: a refusal naming its node, or the
/// kernel stop (cancellation, a bound or an allocator denial) unchanged.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GraphError {
    /// The graph or one of its constructors is refused.
    Refused(GraphRefusal),
    /// The build stopped.
    Stopped(Stop),
}

impl From<GraphRefusal> for GraphError {
    fn from(refusal: GraphRefusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<Stop> for GraphError {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

enum Visit {
    Enter(GraphNodeId),
    Exit(GraphNodeId),
}

impl TypeEnvironment {
    /// Build the finite value rooted at `root`, consuming the graph. A node
    /// used once hands its value to its container; a node used by several
    /// containers is shared through the kernel's bounded value copy.
    pub fn build(
        &self,
        mut graph: ValueGraph,
        root: GraphNodeId,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Value, GraphError> {
        let mut on_path = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut order = Vec::new();
        let mut visits = vec![Visit::Enter(root)];
        while let Some(visit) = visits.pop() {
            bounds.poll()?;
            match visit {
                Visit::Enter(id) => {
                    if seen.contains(&id) {
                        if on_path.contains(&id) {
                            return Err(GraphRefusal {
                                node: id,
                                cause: GraphCause::ContainmentCycle,
                            }
                            .into());
                        }
                        continue;
                    }
                    let node = graph.nodes.get(&id).ok_or(GraphRefusal {
                        node: id,
                        cause: GraphCause::UnknownNode,
                    })?;
                    seen.insert(id);
                    on_path.insert(id);
                    visits.push(Visit::Exit(id));
                    visits.extend(node.children().map(Visit::Enter));
                }
                Visit::Exit(id) => {
                    on_path.remove(&id);
                    order.push(id);
                }
            }
        }
        let mut uses: BTreeMap<GraphNodeId, usize> = BTreeMap::new();
        for id in &order {
            if let Some(node) = graph.nodes.get(id) {
                for child in node.children() {
                    *uses.entry(child).or_default() += 1;
                }
            }
        }
        let mut built: BTreeMap<GraphNodeId, Value> = BTreeMap::new();
        for id in order {
            bounds.poll()?;
            let node = graph.nodes.remove(&id).ok_or(GraphRefusal {
                node: id,
                cause: GraphCause::UnknownNode,
            })?;
            let value = match self.construct(node, &mut built, &mut uses, bounds, storage) {
                Ok(value) => value,
                Err(ConstructError::Cause(cause)) => {
                    return Err(GraphRefusal { node: id, cause }.into())
                }
                Err(ConstructError::Stopped(stop)) => return Err(stop.into()),
            };
            built.insert(id, value);
        }
        built
            .remove(&root)
            .ok_or(GraphRefusal {
                node: root,
                cause: GraphCause::UnknownNode,
            })
            .map_err(GraphError::from)
    }

    fn construct(
        &self,
        node: GraphNode,
        built: &mut BTreeMap<GraphNodeId, Value>,
        uses: &mut BTreeMap<GraphNodeId, usize>,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Value, ConstructError> {
        let mut resolve = |slot: GraphSlot| -> Result<FieldValue, ConstructError> {
            match slot {
                GraphSlot::Value(value) => Ok(FieldValue::Present(value)),
                GraphSlot::Node(id) => {
                    let remaining = uses.entry(id).or_default();
                    *remaining = remaining.saturating_sub(1);
                    let value = if *remaining == 0 {
                        built.remove(&id)
                    } else {
                        match built.get(&id) {
                            Some(value) => Some(copy_shared(value, bounds)?),
                            None => None,
                        }
                    };
                    value
                        .map(FieldValue::Present)
                        .ok_or(ConstructError::Cause(GraphCause::UnknownNode))
                }
                GraphSlot::Absent => Ok(FieldValue::Absent),
                GraphSlot::Null => Ok(FieldValue::Null),
            }
        };
        let refused = |refusal: ConstructionError| match refusal {
            ConstructionError::Refused(refusal) => {
                ConstructError::Cause(GraphCause::Construction(refusal))
            }
            ConstructionError::Stopped(stop) => ConstructError::Stopped(stop),
        };
        match node {
            GraphNode::Record {
                declaration,
                mut fields,
            } => {
                let mut resolved = Vec::with_capacity(fields.len());
                for (name, slot) in &mut fields {
                    let slot = core::mem::replace(slot, GraphSlot::Absent);
                    resolved.push((name.as_str(), resolve(slot)?));
                }
                self.record(declaration, resolved, bounds, storage)
                    .map_err(refused)
            }
            GraphNode::Tuple {
                declaration,
                positions,
            } => {
                let values = positions_values(positions, &mut resolve)?;
                self.tuple(declaration, values, bounds, storage)
                    .map_err(refused)
            }
            GraphNode::Union {
                declaration,
                variant,
                positions,
            } => {
                let values = positions_values(positions, &mut resolve)?;
                self.union(declaration, variant, values, bounds, storage)
                    .map_err(refused)
            }
        }
    }
}

/// Why one node's construction produced no value.
enum ConstructError {
    Cause(GraphCause),
    Stopped(Stop),
}

impl From<Stop> for ConstructError {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

/// The present values of tuple or union positions; absence and `null` refuse
/// at their position.
fn positions_values(
    positions: Vec<GraphSlot>,
    resolve: &mut impl FnMut(GraphSlot) -> Result<FieldValue, ConstructError>,
) -> Result<Vec<Value>, ConstructError> {
    let mut values = Vec::with_capacity(positions.len());
    for (index, slot) in positions.into_iter().enumerate() {
        match resolve(slot)? {
            FieldValue::Present(value) => values.push(value),
            FieldValue::Absent | FieldValue::Null => {
                return Err(ConstructError::Cause(GraphCause::Construction(
                    ConstructionRefusal {
                        component: Component::Position(index),
                        cause: ConstructionCause::TypeMismatch,
                    },
                )))
            }
        }
    }
    Ok(values)
}

/// A second owner of a value another container also holds. Every node built
/// from the graph is a shared composite, union, option, collection or map
/// frame: the owner count is raised and no payload is copied.
fn copy_shared(value: &Value, bounds: &Bounds) -> Result<Value, Stop> {
    bounds.poll()?;
    Ok(match value {
        Value::Option(shared) => Value::Option(shared.clone()),
        Value::Composite(shared) => Value::Composite(shared.clone()),
        Value::Union(shared) => Value::Union(shared.clone()),
        Value::Collection(shared) => Value::Collection(shared.clone()),
        Value::Map(shared) => Value::Map(shared.clone()),
        _ => {
            return Err(Stop::Semantic(filament_exact::SemanticStop::Refused(
                filament_exact::Refusal::CheckedInvariant {
                    cause: filament_exact::CheckedInvariantCause::ValueKindMismatch,
                },
            )))
        }
    })
}
