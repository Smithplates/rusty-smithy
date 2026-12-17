use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use crate::{EntityRef, Model, ResolvedShape, Traits, prelude};

use super::is_kind;

fn has_member_targets(kind: &str) -> bool {
    !matches!(kind, "enum" | "intEnum")
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TargetKind {
    Shape(&'static str),
    StringFamily,
    Error,
}

fn target_kind(label: &str) -> TargetKind {
    TargetKind::Shape(match label {
        "input" | "output" => "structure",
        "error" => return TargetKind::Error,
        "member" => "member",
        "resource" => "resource",
        "identifier" => return TargetKind::StringFamily,
        "" | "property" => "dataType",
        _ => "operation",
    })
}

#[derive(Clone, Copy)]
struct MissingEdge<'a> {
    label: &'static str,
    target: &'a str,
    kind: TargetKind,
}

fn is_selected_label(label: &str, labels: &[&str]) -> bool {
    if labels.is_empty() {
        label != "trait"
    } else {
        labels.contains(&label)
    }
}

#[derive(Clone, Debug)]
pub(super) enum VertexId {
    Known(String),
    InheritedMember(String),
    Anonymous,
}

#[derive(Clone)]
pub(super) struct Vertex<'a> {
    pub id: VertexId,
    pub kind: &'static str,
    // A missing target can have a known ID but no information about its traits.
    pub traits: Option<&'a Traits>,
    pub required_trait: Option<&'static str>,
    pub version: Option<&'a str>,
    pub unresolved_member: bool,
    forward: Vec<(&'static str, usize)>,
    reverse: Vec<(&'static str, usize)>,
}

impl Vertex<'_> {
    pub(super) fn neighbors<'a>(
        &'a self,
        reverse: bool,
        labels: &'a [&str],
    ) -> impl Iterator<Item = usize> + 'a {
        let edges = if reverse {
            &self.reverse
        } else {
            &self.forward
        };
        edges
            .iter()
            .filter(move |(label, _)| is_selected_label(label, labels))
            .map(|&(_, index)| index)
    }
}

#[derive(Clone, Default)]
pub(super) struct Graph<'a> {
    pub nodes: Vec<Vertex<'a>>,
    pub ids: BTreeMap<String, usize>,
    independent: OnceCell<Vec<bool>>,
    pub root_count: usize,
    pub string_targets: Vec<usize>,
    missing: BTreeMap<usize, Vec<MissingEdge<'a>>>,
    missing_errors: BTreeMap<&'a str, usize>,
}

impl<'a> Graph<'a> {
    // A subtree can be skipped on a later walk only if none of its
    // descendants can also be visited through another branch. Peel leaves
    // upwards, stopping at shared children and leaving cycles unmarked.
    pub(super) fn independent_subtrees(&self) -> &[bool] {
        self.independent.get_or_init(|| {
            const EDGES: &[&str] = &["resource", "operation"];
            let mut leaves = Vec::new();
            let mut remaining = Vec::with_capacity(self.nodes.len());
            for (i, node) in self.nodes.iter().enumerate() {
                let count = node.neighbors(false, EDGES).count();
                remaining.push(count);
                if count == 0 {
                    leaves.push(i);
                }
            }
            while let Some(child) = leaves.pop() {
                let mut parents = self.nodes[child].neighbors(true, EDGES);
                if let (Some(parent), None) = (parents.next(), parents.next()) {
                    remaining[parent] -= 1;
                    if remaining[parent] == 0 {
                        leaves.push(parent);
                    }
                }
            }
            remaining.into_iter().map(|count| count == 0).collect()
        })
    }

    pub(super) fn new(model: &'a Model) -> Self {
        let mut graph = Self::default();
        for shape in prelude::SHAPES {
            let id = format!("smithy.api#{}", shape.name);
            graph.add(&id, shape.kind, model);
            for member in shape.members {
                graph.add(&format!("{id}${}", member.name), "member", model);
            }
        }
        for (id, shape) in &model.shapes {
            graph.add(id, shape.keyword(), model);
            for member in shape.members() {
                graph.add(&format!("{id}${}", member.name), "member", model);
            }
        }
        graph.root_count = graph.nodes.len();
        for shape in prelude::SHAPES {
            let id = format!("smithy.api#{}", shape.name);
            for member in shape.members {
                let target = has_member_targets(shape.kind).then_some(member.target);
                graph.member(&id, member.name, target);
            }
        }
        for (id, shape) in &model.shapes {
            graph.connect(id, shape);
        }
        for index in 0..graph.nodes.len() {
            if let Some(traits) = graph.nodes[index].traits {
                for id in traits.keys() {
                    let _ = graph.edge(index, "trait", id);
                }
            }
        }
        graph
    }

    fn add(&mut self, id: &str, kind: &'static str, model: &'a Model) {
        let _ = self.ids.insert(id.to_owned(), self.nodes.len());
        self.push(
            VertexId::Known(id.to_owned()),
            kind,
            Some(model.schema_traits(id)),
        );
    }

    fn push(&mut self, id: VertexId, kind: &'static str, traits: Option<&'a Traits>) {
        self.nodes.push(Vertex {
            id,
            kind,
            traits,
            required_trait: None,
            version: None,
            unresolved_member: false,
            forward: Vec::new(),
            reverse: Vec::new(),
        });
    }

    fn edge(&mut self, source: usize, label: &'static str, target: &str) -> bool {
        let Some(&dest) = self.ids.get(target) else {
            return false;
        };
        self.link(source, label, dest);
        true
    }

    fn link(&mut self, source: usize, label: &'static str, dest: usize) {
        self.nodes[source].forward.push((label, dest));
        self.nodes[dest].reverse.push((label, source));
    }

    fn relationship(
        &mut self,
        owner: usize,
        label: &'static str,
        target: &'a str,
        kind: TargetKind,
    ) {
        if !self.edge(owner, label, target) {
            // A declared error always implies a structure with @error. Include
            // it before evaluating negations, even when the target is missing.
            if kind == TargetKind::Error {
                let dest = self.missing_errors.get(target).copied().unwrap_or_else(|| {
                    let dest = self.placeholder(VertexId::Known(target.into()), kind);
                    let _ = self.missing_errors.insert(target, dest);
                    dest
                });
                self.link(owner, label, dest);
                return;
            }
            self.missing.entry(owner).or_default().push(MissingEdge {
                label,
                target,
                kind,
            });
        }
    }

    pub(super) fn has_declared_missing_neighbor(
        &self,
        sources: &BTreeSet<usize>,
        labels: &[&str],
    ) -> bool {
        !self.missing.is_empty()
            && sources
                .iter()
                .filter_map(|source| self.missing.get(source))
                .flatten()
                .any(|edge| !edge.target.is_empty() && is_selected_label(edge.label, labels))
    }

    pub(super) fn with_missing_edges(
        &self,
        unavailable: &BTreeSet<&str>,
        missing_members: &BTreeMap<String, String>,
    ) -> Option<Self> {
        if self.missing.is_empty() && unavailable.is_empty() {
            return None;
        }
        let mut graph = self.clone();
        graph.independent = OnceCell::new();
        // Only a traversal of an incomplete relationship can reach a placeholder.
        // Starting shapes, lookup by ID, and the resolved model stay unchanged.
        let edges: Vec<_> = self
            .missing
            .iter()
            .flat_map(|(&owner, edges)| edges.iter().copied().map(move |edge| (owner, edge)))
            .map(|(owner, mut edge)| {
                if edge.target.is_empty()
                    && let VertexId::Known(member) = &self.nodes[owner].id
                    && let Some(target) = missing_members.get(member)
                {
                    edge.target = target;
                }
                (owner, edge)
            })
            .collect();
        let mut data_requirements: BTreeMap<_, _> = self
            .missing_errors
            .keys()
            .map(|&target| (target, Some(TargetKind::Error)))
            .collect();
        for &(_, MissingEdge { target, kind, .. }) in &edges {
            let is_restricted_data = match kind {
                TargetKind::Shape(kind) => kind != "dataType" && is_kind(kind, "dataType"),
                TargetKind::StringFamily | TargetKind::Error => true,
            };
            if !target.is_empty() && is_restricted_data {
                let requirement = data_requirements.entry(target).or_insert(Some(kind));
                if *requirement != Some(kind) {
                    *requirement = None;
                }
            }
        }
        let mut missing_targets: BTreeMap<_, _> = self
            .missing_errors
            .iter()
            .map(|(&target, &dest)| ((target, TargetKind::Error), dest))
            .collect();
        for (
            owner,
            MissingEdge {
                label,
                target,
                mut kind,
            },
        ) in edges
        {
            if target.is_empty() {
                let dest = graph.placeholder(VertexId::Anonymous, kind);
                graph.link(owner, label, dest);
                continue;
            }
            // Share a generic data reference with a unique restricted data
            // requirement. Conflicting roles cannot connect through it.
            if kind == TargetKind::Shape("dataType")
                && let Some(Some(required)) = data_requirements.get(target)
            {
                kind = *required;
            }
            let dest = *missing_targets
                .entry((target, kind))
                .or_insert_with(|| graph.placeholder(VertexId::Known(target.into()), kind));
            graph.link(owner, label, dest);
        }
        for id in unavailable {
            let Some(&owner) = self.ids.get(*id) else {
                continue;
            };
            let kind = self.nodes[owner].kind;
            let inherited: &[&str] = match kind {
                "structure" | "union" | "list" | "map" | "enum" | "intEnum" => &["member"],
                "service" => &["operation", "resource", "error"],
                "operation" => &["error"],
                _ => &[],
            };
            for &label in inherited {
                let identity = if label == "member" {
                    VertexId::InheritedMember((*id).into())
                } else {
                    VertexId::Anonymous
                };
                let dest = graph.placeholder(identity, target_kind(label));
                graph.link(owner, label, dest);
                if label == "member" && has_member_targets(kind) {
                    let target = graph.placeholder(VertexId::Anonymous, target_kind(""));
                    graph.link(dest, "", target);
                }
            }
        }
        // A missing member may link to an existing error without adding a node.
        (!self.missing.is_empty() || graph.nodes.len() != self.nodes.len()).then_some(graph)
    }

    fn placeholder(&mut self, id: VertexId, kind: TargetKind) -> usize {
        let dest = self.nodes.len();
        let kind = match kind {
            TargetKind::Shape(kind) => kind,
            TargetKind::Error => {
                // Operation and service errors require @error, but the
                // relationship says nothing about its client/server value.
                self.push(id, "structure", None);
                self.nodes[dest].required_trait = Some(crate::operation::ERROR);
                let _ = self.edge(dest, "trait", crate::operation::ERROR);
                return dest;
            }
            TargetKind::StringFamily => {
                self.string_targets.push(dest);
                crate::aggregate::STRING_TARGET_KINDS[0]
            }
        };
        self.push(id, kind, None);
        dest
    }

    fn member(&mut self, root: &str, name: &str, target: Option<&'a str>) {
        let index = self.ids[&format!("{root}${name}")];
        let owner = self.ids[root];
        self.link(owner, "member", index);
        if let Some(target) = target {
            let kind = if self.nodes[owner].kind == "map" && name == "key" {
                TargetKind::StringFamily
            } else {
                target_kind("")
            };
            self.relationship(index, "", target, kind);
            self.nodes[index].unresolved_member = self.nodes[index].forward.is_empty();
        }
    }

    fn connect(&mut self, id: &str, shape: &'a ResolvedShape) {
        let source = self.ids[id];
        if let Some(entity) = shape.entity() {
            if let EntityRef::Service(service) = entity {
                self.nodes[source].version = Some(service.version.as_deref().unwrap_or_default());
            }
            for (property, target) in entity.relationships() {
                let label = match property {
                    "errors" => "error",
                    "operations" => "operation",
                    "resources" => "resource",
                    "identifiers" => "identifier",
                    "properties" => "property",
                    "collectionOperations" => "collectionOperation",
                    lifecycle => lifecycle,
                };
                self.relationship(source, label, target, target_kind(label));
            }
            return;
        }
        match shape {
            ResolvedShape::Operation(op) => {
                for (label, target) in op.effective_relationships() {
                    self.relationship(source, label, target, target_kind(label));
                }
            }
            _ => {
                for member in shape.members() {
                    let target =
                        has_member_targets(shape.keyword()).then_some(member.target.as_str());
                    self.member(id, &member.name, target);
                }
            }
        }
    }
}
