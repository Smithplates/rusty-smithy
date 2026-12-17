use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::convert::Infallible;
use std::rc::Rc;

use rusty_smithy_ast::Lifecycle;

use super::{Evidence, is_kind, kinds::Kind};
use crate::{
    DiagnosticKind, ENUM_VALUE, EntityRef, MetadataValue as Value, Model, ResolvedShape, Traits,
    entity::ResourceBindingReport, prelude, shape_id::ShapeId, target::MemberTargetFailure,
};

pub(super) const SYNTHETIC_ENUM: &str = "smithy.synthetic#enum";

fn enum_definition(member: &Vertex<'_>) -> Option<Value> {
    let VertexId::Known(id) = &member.id else {
        return None;
    };
    let traits = member.traits.as_deref()?;
    let Value::String(value) = traits.get(ENUM_VALUE)? else {
        return None;
    };
    let mut fields = Traits::from([
        (
            "name".into(),
            Value::String(ShapeId::split(id).member?.into()),
        ),
        ("value".into(), Value::String(value.clone())),
    ]);
    if let Some(doc) = traits.get("smithy.api#documentation") {
        drop(fields.insert("documentation".into(), doc.clone()));
    }
    if traits.contains_key("smithy.api#deprecated") {
        drop(fields.insert("deprecated".into(), Value::Boolean(true)));
    }
    let mut tags = match traits.get("smithy.api#tags") {
        Some(Value::Array(tags)) => tags.clone(),
        _ => Vec::new(),
    };
    if traits.contains_key("smithy.api#internal") {
        let tag = Value::String("internal".into());
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    if !tags.is_empty() {
        drop(fields.insert("tags".into(), Value::Array(tags)));
    }
    Some(Value::Object(fields))
}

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
    RELATIONSHIPS
        .iter()
        .find(|(name, _, _)| *name == label)
        .expect("declared relationship has a target kind")
        .2
}

const RELATIONSHIPS: &[(&str, &[&str], TargetKind)] = {
    use TargetKind::{Error, Shape, StringFamily};
    const fn lifecycle(role: Lifecycle) -> (&'static str, &'static [&'static str], TargetKind) {
        (role.keyword(), &["resource"], Shape("operation"))
    }
    &[
        ("input", &["operation"], Shape("structure")),
        ("output", &["operation"], Shape("structure")),
        ("error", &["operation", "service"], Error),
        (
            "member",
            &["aggregateType", "enum", "intEnum"],
            Shape("member"),
        ),
        ("resource", &["service", "resource"], Shape("resource")),
        ("identifier", &["resource"], StringFamily),
        ("", &["member"], Shape("dataType")),
        ("property", &["resource"], Shape("dataType")),
        ("operation", &["service", "resource"], Shape("operation")),
        ("collectionOperation", &["resource"], Shape("operation")),
        lifecycle(Lifecycle::Read),
        lifecycle(Lifecycle::Update),
        lifecycle(Lifecycle::Delete),
        lifecycle(Lifecycle::Put),
        lifecycle(Lifecycle::List),
        lifecycle(Lifecycle::Create),
    ]
};

pub(super) fn kind_edges(kinds: &[Kind]) -> Vec<(usize, &'static str, usize)> {
    let mut edges = Vec::new();
    for (i, source) in kinds.iter().enumerate() {
        for (j, target) in kinds.iter().enumerate() {
            if source.owner.is_none() && source.name == target.name {
                edges.push((i, "mixin", j));
            }
            if target.owner.is_none() && crate::traits::can_define_trait(target.name) {
                edges.push((i, "trait", j));
            }
            for &(label, sources, dest) in RELATIONSHIPS {
                if !sources.iter().any(|name| is_kind(source.name, name)) {
                    continue;
                }
                let compatible = match dest {
                    TargetKind::Shape("member") => {
                        source.has_members && target.owner == Some(source.name)
                    }
                    TargetKind::Shape(kind) => is_kind(target.name, kind),
                    TargetKind::Error => target.name == "structure",
                    TargetKind::StringFamily => is_kind(target.name, "string"),
                };
                if compatible && (!label.is_empty() || source.owner.is_some_and(has_member_targets))
                {
                    edges.push((i, label, j));
                }
            }
        }
    }
    edges
}

#[derive(Clone, Copy)]
struct MissingEdge<'a> {
    owner: usize,
    label: &'static str,
    target: &'a str,
    kind: TargetKind,
}

pub(super) fn is_selected_label(kind: &str, label: &str, labels: &[&str]) -> bool {
    if labels.is_empty() {
        label != "trait"
    } else {
        labels.contains(&label)
            || (kind == "resource"
                && labels.contains(&"instanceOperation")
                && matches!(label, "operation" | "read" | "update" | "delete" | "put"))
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
    pub traits: Option<Cow<'a, Traits>>,
    settled_traits: Option<&'a HashSet<String>>,
    pub(super) eligible_traits: Option<Rc<BTreeMap<String, bool>>>,
    pub required_trait: Option<&'static str>,
    pub version: Option<&'a str>,
    pub unresolved_member: bool,
    forward: Vec<(&'static str, usize)>,
    reverse: Vec<(&'static str, usize)>,
}

impl Vertex<'_> {
    pub(super) fn requires_error(&self) -> bool {
        self.requires_trait(crate::operation::ERROR)
    }

    pub(super) fn may_inherit(&self, id: &str) -> bool {
        self.eligible_traits
            .as_ref()
            .is_some_and(|traits| traits.contains_key(id))
            && self
                .settled_traits
                .is_none_or(|settled| !settled.contains(id))
    }

    pub(super) fn possible_trait_ids(&self) -> impl Iterator<Item = &str> {
        self.eligible_traits
            .iter()
            .flat_map(|traits| traits.keys())
            .filter(|id| self.may_inherit(id))
            .map(String::as_str)
    }

    pub(super) fn may_inherit_null(&self, id: &str) -> bool {
        self.eligible_traits
            .as_ref()
            .and_then(|traits| traits.get(id))
            == Some(&true)
    }

    pub(super) fn requires_trait(&self, id: &str) -> bool {
        self.required_trait == Some(id)
    }

    pub(super) fn edges(&self, reverse: bool) -> &[(&'static str, usize)] {
        if reverse {
            &self.reverse
        } else {
            &self.forward
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Graph<'a> {
    pub nodes: Rc<Vec<Vertex<'a>>>,
    pub ids: BTreeMap<String, usize>,
    independent: OnceCell<Vec<bool>>,
    pub root_count: usize,
    pub has_missing_errors: bool,
    pub has_required_traits: bool,
    pub open_trait_sources: Vec<usize>,
    trait_definitions: Vec<usize>,
    pub string_targets: Vec<usize>,
    pub uncertain_edges: BTreeSet<Edge>,
    declared_operations: Vec<(usize, usize)>,
    rejected_member_edges: Vec<(usize, usize)>,
    missing: Vec<MissingEdge<'a>>,
    root_scopes: BTreeMap<usize, usize>,
    scope_rejections: Vec<Rc<BTreeSet<Edge>>>,
    reverse_rejections: BTreeMap<Edge, BTreeSet<usize>>,
    destinations: BTreeSet<usize>,
}

type Edge = (usize, &'static str, usize);
type BindingScopes = BTreeMap<usize, Rc<BTreeSet<Edge>>>;

#[derive(Clone, Copy)]
struct Traversal {
    scope: usize,
    destination: Option<usize>,
}

struct ContainmentOrder {
    resources: Vec<usize>,
    duplicates: BTreeSet<usize>,
}

#[derive(Clone, Copy)]
pub(super) struct VertexLayout {
    vertices: usize,
}

impl VertexLayout {
    fn position(self, index: usize) -> (usize, usize) {
        if index < self.vertices {
            (index, 0)
        } else {
            (index % self.vertices, index / self.vertices)
        }
    }

    pub(super) fn origin(self, index: usize) -> usize {
        self.position(index).0
    }

    fn index(self, origin: usize, context: usize) -> usize {
        origin + context * self.vertices
    }
}

impl<'a> Graph<'a> {
    // A subtree can be skipped on a later walk only if none of its
    // descendants can also be visited through another branch. Peel leaves
    // upwards, stopping at shared children and leaving cycles unmarked.
    pub(super) fn independent_subtrees(&self) -> &[bool] {
        self.independent.get_or_init(|| {
            const EDGES: &[&str] = &["resource", "operation"];
            let evidence = Evidence {
                include_excluded_edges: true,
                ..Evidence::ORDINARY
            };
            let mut leaves = Vec::new();
            let mut remaining = Vec::with_capacity(self.nodes.len());
            for i in 0..self.nodes.len() {
                let count = self.neighbors(i, false, EDGES, evidence).count();
                remaining.push(count);
                if count == 0 {
                    leaves.push(i);
                }
            }
            while let Some(child) = leaves.pop() {
                let mut parents = self.neighbors(child, true, EDGES, evidence);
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

    pub(super) fn new(model: &'a Model, recovery: Option<&'a super::Recovery<'_>>) -> Self {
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
            if let Some(parents) = model.mixins.get(id) {
                for parent in parents {
                    graph.relationship(
                        graph.ids[id],
                        "mixin",
                        parent,
                        TargetKind::Shape(shape.keyword()),
                    );
                }
            }
            graph.connect(id, shape);
        }
        for index in 0..graph.nodes.len() {
            let Some(Cow::Borrowed(traits)) = graph.nodes[index].traits else {
                continue;
            };
            if traits.contains_key(super::TRAIT) {
                graph.trait_definitions.push(index);
            }
            for id in traits.keys() {
                let _ = graph.edge(index, "trait", id);
            }
            // Java exposes the synthetic key only for string enums whose
            // effective members all have string values. It has no model edge.
            if graph.nodes[index].kind == "enum"
                && let Some(items) = graph
                    .neighbors(index, false, &["member"], Evidence::ORDINARY)
                    .map(|i| enum_definition(&graph.nodes[i]))
                    .collect::<Option<Vec<_>>>()
            {
                let mut view = traits.clone();
                drop(view.insert(SYNTHETIC_ENUM.into(), Value::Array(items)));
                graph.nodes_mut()[index].traits = Some(Cow::Owned(view));
            }
        }
        if let Some(recovery) = recovery {
            for (owner, errors) in recovery.missing_errors {
                if let Some(&source) = graph.ids.get(owner) {
                    for target in errors {
                        graph.missing.push(MissingEdge {
                            owner: source,
                            label: "error",
                            target,
                            kind: TargetKind::Error,
                        });
                    }
                }
            }
        }
        graph.link_declared(recovery.map(|r| r.member_target_failures));
        graph.open_traits(recovery);
        if recovery.is_some_and(|r| r.service.is_none()) {
            for dest in graph.root_count..graph.nodes.len() {
                for &(label, owner) in &graph.nodes[dest].reverse {
                    if label == "operation" && graph.nodes[owner].kind == "service" {
                        graph.declared_operations.push((owner, dest));
                    }
                }
            }
        }
        graph
    }

    fn open_traits(&mut self, recovery: Option<&'a super::Recovery<'_>>) {
        for (id, settled) in recovery.into_iter().flat_map(|r| r.settled_traits) {
            if let Some(&i) = self.ids.get(id) {
                self.nodes_mut()[i].settled_traits = Some(settled);
                self.open_trait_sources.push(i);
            }
        }
        if self.open_trait_sources.is_empty() {
            return;
        }
        self.has_required_traits = true;
        // Parse each definition once; members with different owner kinds
        // can inherit different traits even though their vertex kinds match.
        let mut groups = BTreeMap::<_, (Vec<usize>, BTreeMap<String, bool>)>::new();
        for &i in &self.open_trait_sources {
            let node = &self.nodes[i];
            let owner = node
                .edges(true)
                .iter()
                .find_map(|&(label, j)| (label == "member").then_some(self.nodes[j].kind));
            let kind = Kind {
                name: node.kind,
                owner,
                has_members: node
                    .edges(false)
                    .iter()
                    .any(|&(label, _)| label == "member"),
            };
            groups.entry(kind).or_default().0.push(i);
        }
        for &i in &self.trait_definitions {
            let node = &self.nodes[i];
            let VertexId::Known(id) = &node.id else {
                continue;
            };
            let outputs = node
                .traits
                .as_deref()
                .and_then(super::constraint)
                .and_then(|text| super::parser::parse(text).ok())
                .map(|rule| super::kinds::outputs(&rule));
            for (kind, (_, traits)) in &mut groups {
                if outputs
                    .as_ref()
                    .is_none_or(|outputs| kind.can_match(outputs))
                {
                    let _ = traits.insert(id.clone(), node.kind == "document");
                }
            }
        }
        for (indices, traits) in groups.into_values() {
            let traits = Rc::new(traits);
            for i in indices {
                self.nodes_mut()[i].eligible_traits = Some(Rc::clone(&traits));
            }
        }
    }

    pub(super) fn evidence_graphs(&self, model: &Model) -> Option<[Self; 2]> {
        if self.declared_operations.is_empty() {
            return None;
        }
        let mut valid = None;
        let mut mark_uncertain = |source, label, dest| {
            if let Some(dest) = dest {
                let _ = valid
                    .get_or_insert_with(|| self.clone())
                    .uncertain_edges
                    .insert((source, label, dest));
            }
        };
        for (id, shape) in &model.shapes {
            let namespace = crate::mixins::namespace(id);
            if let Some(entity) = shape.entity() {
                if model.forbids_entity_relationships(id, entity) {
                    let source = self.ids[id];
                    for &(label, dest) in self.nodes[source].edges(false) {
                        if label != "trait" {
                            mark_uncertain(source, label, Some(dest));
                        }
                    }
                    continue;
                }
                for edge in entity.relationships() {
                    if model
                        .check_relationship(id, edge.role, edge.target, None)
                        .is_err()
                    {
                        mark_uncertain(
                            self.ids[id],
                            relationship_label(edge.role),
                            self.ids.get(edge.target).copied(),
                        );
                    }
                }
            } else if let ResolvedShape::Operation(op) = shape {
                let is_mixin = model.is_mixin(id);
                for (role, target) in op.relationships() {
                    if model
                        .check_operation_target(namespace, role, target, is_mixin, None)
                        .is_err()
                    {
                        mark_uncertain(
                            self.ids[id],
                            relationship_label(role),
                            self.ids.get(target).copied(),
                        );
                    }
                }
            } else if has_member_targets(shape.keyword()) {
                for member in shape.members() {
                    if let Some(&dest) = self.ids.get(&member.target)
                        && model
                            .eligible_member_target_kind(id, shape, member)
                            .is_none()
                    {
                        mark_uncertain(self.ids[&format!("{id}${}", member.name)], "", Some(dest));
                    }
                }
            }
        }
        let order = self.containment_evidence(model, &mut mark_uncertain);
        self.mark_invalid_resource_bindings(model, mark_uncertain);
        if !self.rejected_member_edges.is_empty() {
            valid
                .get_or_insert_with(|| self.clone())
                .uncertain_edges
                .extend(
                    self.rejected_member_edges
                        .iter()
                        .map(|&(owner, target)| (owner, "", target)),
                );
        }
        let (scopes, direct) = valid
            .as_ref()
            .unwrap_or(self)
            .binding_scopes(model, order.as_ref());
        let mut valid =
            valid.or_else(|| (!scopes.is_empty() || !direct.is_empty()).then(|| self.clone()))?;
        valid.uncertain_edges.extend(direct);
        valid.install_scopes(scopes);
        valid.independent = OnceCell::new();
        let mut independent = self.clone();
        independent.independent = OnceCell::new();
        independent.uncertain_edges.extend(
            self.declared_operations
                .iter()
                .map(|&(owner, dest)| (owner, "operation", dest)),
        );
        Some([independent, valid])
    }

    fn install_scopes(&mut self, scopes: BindingScopes) {
        let mut equivalent = BTreeMap::new();
        for (root, rejected) in scopes {
            if !rejected.is_empty() {
                let next = equivalent.len() + 1;
                let scope = *equivalent.entry(rejected).or_insert(next);
                let _ = self.root_scopes.insert(root, scope);
                if self.nodes[root].kind == "service" {
                    let _ = self.destinations.insert(scope);
                }
            }
        }
        // Equal exclusions have identical traversal behavior. Joining their
        // frontiers avoids walking a shared endpoint once per service.
        self.scope_rejections
            .resize_with(equivalent.len(), Rc::default);
        for (rejected, scope) in equivalent {
            if self.destinations.contains(&scope) {
                for &edge in rejected.iter() {
                    let _ = self
                        .reverse_rejections
                        .entry(edge)
                        .or_default()
                        .insert(scope);
                }
            }
            self.scope_rejections[scope - 1] = rejected;
        }
    }

    fn containment_evidence(
        &self,
        model: &Model,
        mut mark_uncertain: impl FnMut(usize, &'static str, Option<usize>),
    ) -> Option<ContainmentOrder> {
        let mut duplicates = BTreeSet::new();
        let Ok(order) = model.check_containment(&mut |id, edge, kind| {
            if matches!(kind, DiagnosticKind::ResourceCycle(_)) {
                mark_uncertain(self.ids[id], "resource", self.ids.get(edge.target).copied());
            } else {
                let _ = duplicates.insert(self.ids[id]);
            }
            Ok::<_, Infallible>(())
        });
        (!duplicates.is_empty()).then(|| ContainmentOrder {
            resources: order.into_iter().map(|id| self.ids[id]).collect(),
            duplicates,
        })
    }

    fn binding_scopes(
        &self,
        model: &Model,
        containment: Option<&ContainmentOrder>,
    ) -> (BindingScopes, BTreeSet<Edge>) {
        let order = containment.map(|containment| {
            containment
                .resources
                .iter()
                .rev()
                .enumerate()
                .map(|(rank, &id)| (id, rank))
                .collect()
        });
        let mut scopes = BTreeMap::new();
        let mut direct = BTreeSet::new();
        for (id, shape) in &model.shapes {
            if let ResolvedShape::Service(service) = shape {
                let owner = self.ids[id];
                let mut rejected = self.rejected_operation_bindings(model, id, service);
                if let Some(order) = &order {
                    self.reject_duplicate_resources(owner, order, &mut rejected);
                }
                rejected.retain(|&edge| {
                    if edge.0 == owner {
                        let _ = direct.insert(edge);
                        false
                    } else {
                        true
                    }
                });
                if !rejected.is_empty() {
                    drop(scopes.insert(owner, Rc::new(rejected)));
                }
            }
        }
        if let (Some(containment), Some(order)) = (containment, order.as_ref()) {
            self.resource_binding_scopes(containment, order, &mut scopes);
        }
        (scopes, direct)
    }

    fn resource_binding_scopes(
        &self,
        containment: &ContainmentOrder,
        order: &BTreeMap<usize, usize>,
        scopes: &mut BindingScopes,
    ) {
        // Only roots that can reach a reported duplicate can have a conflict.
        let mut pending: Vec<_> = containment.duplicates.iter().copied().collect();
        let mut affected = BTreeSet::new();
        while let Some(resource) = pending.pop() {
            if affected.insert(resource) {
                pending.extend(
                    self.neighbors(resource, true, &["resource"], Evidence::ORDINARY)
                        .filter(|parent| order.contains_key(parent)),
                );
            }
        }
        for &root in containment
            .resources
            .iter()
            .filter(|id| affected.contains(id))
        {
            let mut children = self
                .neighbors(root, false, &["resource"], Evidence::ORDINARY)
                .filter(|child| order.contains_key(child));
            let Some(first) = children.next() else {
                continue;
            };
            if children.next().is_none() {
                if let Some(inherited) = scopes.get(&first).cloned() {
                    drop(scopes.insert(root, inherited));
                }
            } else {
                let mut rejected = BTreeSet::new();
                self.reject_duplicate_resources(root, order, &mut rejected);
                if !rejected.is_empty() {
                    drop(scopes.insert(root, Rc::new(rejected)));
                }
            }
        }
    }

    fn reject_duplicate_resources(
        &self,
        service: usize,
        order: &BTreeMap<usize, usize>,
        rejected: &mut BTreeSet<Edge>,
    ) {
        // Direct bindings are already claimed. Visit the rest in the
        // validator's parent-first order, leaving out cycle back edges.
        let mut seen = BTreeSet::new();
        let mut pending = BTreeSet::new();
        for child in self.neighbors(service, false, &["resource"], Evidence::ORDINARY) {
            if let Some(&rank) = order.get(&child) {
                let _ = seen.insert(child);
                let _ = pending.insert((rank, child));
            }
        }
        while let Some((rank, parent)) = pending.pop_first() {
            for child in self.neighbors(parent, false, &["resource"], Evidence::ORDINARY) {
                if let Some(&child_rank) = order.get(&child)
                    && rank < child_rank
                {
                    if seen.insert(child) {
                        let _ = pending.insert((child_rank, child));
                    } else {
                        let _ = rejected.insert((parent, "resource", child));
                    }
                }
            }
        }
    }

    fn rejected_operation_bindings(
        &self,
        model: &Model,
        id: &str,
        service: &crate::ResolvedService,
    ) -> BTreeSet<Edge> {
        let mut rejected_bindings = BTreeMap::<_, BTreeSet<_>>::new();
        let Ok(()) = model.check_service(
            id,
            service,
            None,
            &mut BTreeSet::new(),
            &mut |id, edge, kind| {
                if matches!(kind, DiagnosticKind::MultipleBindings(_)) {
                    let _ = rejected_bindings
                        .entry(self.ids[id])
                        .or_default()
                        .insert(self.ids[edge.target]);
                }
                Ok::<_, Infallible>(())
            },
        );
        let mut bindings = BTreeSet::new();
        for (owner, rejected) in rejected_bindings {
            // A duplicate owner is reported once even if it binds several roles.
            for &(label, dest) in self.nodes[owner].edges(false) {
                if label != "trait" && rejected.contains(&dest) {
                    let _ = bindings.insert((owner, label, dest));
                }
            }
        }
        bindings
    }

    fn mark_invalid_resource_bindings(
        &self,
        model: &Model,
        mut mark_uncertain: impl FnMut(usize, &'static str, Option<usize>),
    ) {
        let mut rejected_fields = BTreeMap::<_, BTreeSet<_>>::new();
        let Ok(()) = model.check_resource_bindings::<Infallible>(
            None,
            ResourceBindingReport::Evidence {
                exclude: &mut |id, edge| {
                    if edge.role == "properties" {
                        let _ = rejected_fields.entry(id).or_default().insert(edge.key);
                    } else {
                        mark_uncertain(
                            self.ids[id],
                            relationship_label(edge.role),
                            self.ids.get(edge.target).copied(),
                        );
                    }
                },
                invalid_identifiers: BTreeSet::new(),
            },
        );
        for (id, rejected) in rejected_fields {
            let ResolvedShape::Resource(resource) = &model.shapes[id] else {
                continue;
            };
            // A selector edge can stand for several fields with the same target.
            let supported: BTreeSet<_> = resource
                .properties
                .iter()
                .filter(|(key, _)| !rejected.contains(key.as_str()))
                .map(|(_, target)| target)
                .collect();
            let owner = self.ids[id];
            // Unresolved targets are linked placeholders outside the ID index.
            for &(label, dest) in self.nodes[owner].edges(false) {
                if label == "property"
                    && let VertexId::Known(target) = &self.nodes[dest].id
                    && !supported.contains(target)
                {
                    mark_uncertain(owner, label, Some(dest));
                }
            }
        }
    }

    pub(super) fn neighbors<'b>(
        &'b self,
        index: usize,
        reverse: bool,
        labels: &'b [&str],
        evidence: Evidence,
    ) -> impl Iterator<Item = usize> + 'b {
        let layout = self.vertex_layout();
        let (origin, mut context) = layout.position(index);
        if self.nodes[origin].kind == "service" {
            context = self.root_scope(origin);
        }
        let traversal = self.traversal(context);
        let scoped_rejections = traversal
            .scope
            .checked_sub(1)
            .map(|i| &self.scope_rejections[i]);
        let node = &self.nodes[origin];
        let edges = node
            .edges(reverse)
            .iter()
            .filter(move |&&(label, _)| is_selected_label(node.kind, label, labels))
            .map(move |&(label, next)| (label, next, reverse));
        let owners = (node.kind == "resource" && labels.contains(&"bound"))
            .then_some(&node.reverse)
            .into_iter()
            .flatten()
            .filter(|&&(label, _)| label == "resource")
            .map(|&(label, next)| (label, next, true));
        let additional_traits = (labels.contains(&"trait") && evidence.allows_inherited_traits())
            .then(|| self.possible_traits(origin, reverse))
            .into_iter()
            .flatten()
            .map(move |next| ("trait", next, reverse));
        edges
            .chain(owners)
            .chain(additional_traits)
            .filter_map(move |(label, next, reverse)| {
                let edge = if reverse {
                    (next, label, origin)
                } else {
                    (origin, label, next)
                };
                if !evidence.include_excluded_edges
                    && (self.uncertain_edges.contains(&edge)
                        || scoped_rejections.is_some_and(|set| set.contains(&edge)))
                {
                    return None;
                }
                let check_reverse = reverse && !evidence.include_excluded_edges;
                if self.nodes[next].kind == "service" {
                    return (!check_reverse
                        || traversal
                            .destination
                            .is_none_or(|scope| scope == self.root_scope(next)))
                    .then_some((next, 0, None));
                }
                let rejected = check_reverse
                    .then(|| self.reverse_rejections.get(&edge))
                    .flatten();
                match (traversal.destination, rejected) {
                    (Some(scope), Some(rejected)) if rejected.contains(&scope) => None,
                    (None, Some(rejected)) => {
                        // One lane can finish at an unscoped service (or a shape
                        // other than a service). Other lanes name one destination
                        // scope, so reverse cycles never accumulate sets of scopes.
                        Some((next, self.context(traversal.scope, 0), Some(rejected)))
                    }
                    _ => Some((next, context, None)),
                }
            })
            .flat_map(move |(next, context, rejected)| {
                std::iter::once(layout.index(next, context)).chain(rejected.into_iter().flat_map(
                    move |rejected| {
                        self.destinations
                            .iter()
                            .filter(move |scope| !rejected.contains(scope))
                            .map(move |&scope| {
                                layout.index(next, self.context(traversal.scope, scope))
                            })
                    },
                ))
            })
    }

    pub(super) fn edge_is_evidence(
        &self,
        index: usize,
        label: &'static str,
        next: usize,
        reverse: bool,
        evidence: Evidence,
    ) -> bool {
        evidence.include_excluded_edges
            || self.uncertain_edges.is_empty()
            || !self.uncertain_edges.contains(&if reverse {
                (next, label, index)
            } else {
                (index, label, next)
            })
    }

    fn possible_traits(&self, index: usize, reverse: bool) -> impl Iterator<Item = usize> + '_ {
        let candidates: &[usize] =
            if reverse && self.trait_definitions.binary_search(&index).is_ok() {
                &self.open_trait_sources
            } else if !reverse && self.nodes[index].eligible_traits.is_some() {
                &self.trait_definitions
            } else {
                &[]
            };
        candidates.iter().copied().filter(move |&other| {
            let (source, definition) = if reverse { (other, index) } else { (index, other) };
            !self.nodes[index].edges(reverse).contains(&("trait", other))
                && matches!(&self.nodes[definition].id, VertexId::Known(id) if self.nodes[source].may_inherit(id))
        })
    }

    fn root_scope(&self, root: usize) -> usize {
        self.root_scopes.get(&root).copied().unwrap_or(0)
    }

    fn traversal(&self, context: usize) -> Traversal {
        let width = self.scope_rejections.len() + 1;
        Traversal {
            scope: context % width,
            destination: (context / width).checked_sub(1),
        }
    }

    fn context(&self, scope: usize, destination: usize) -> usize {
        scope + (destination + 1) * (self.scope_rejections.len() + 1)
    }

    pub(super) fn root_vertex(&self, index: usize) -> usize {
        if self.nodes[index].kind == "resource" {
            self.vertex_layout().index(index, self.root_scope(index))
        } else {
            index
        }
    }

    pub(super) fn roots(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.root_count).map(|i| self.root_vertex(i))
    }

    // Scoped vertices share their original shape and adjacency. The context
    // survives both directions of traversal and resets on reaching a service.
    pub(super) fn vertex_layout(&self) -> VertexLayout {
        VertexLayout {
            vertices: self.nodes.len(),
        }
    }

    pub(super) fn origin(&self, index: usize) -> usize {
        self.vertex_layout().origin(index)
    }

    pub(super) fn vertex(&self, index: usize) -> &Vertex<'a> {
        &self.nodes[self.origin(index)]
    }

    pub(super) fn nodes_mut(&mut self) -> &mut Vec<Vertex<'a>> {
        Rc::make_mut(&mut self.nodes)
    }

    pub(super) fn has_scopes(&self) -> bool {
        !self.scope_rejections.is_empty()
    }

    pub(super) fn has_excluded_edges(&self) -> bool {
        !self.uncertain_edges.is_empty() || self.has_scopes()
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
        self.nodes_mut().push(Vertex {
            id,
            kind,
            traits: traits.map(Cow::Borrowed),
            settled_traits: None,
            eligible_traits: None,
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
        let nodes = self.nodes_mut();
        nodes[source].forward.push((label, dest));
        nodes[dest].reverse.push((label, source));
    }

    fn relationship(
        &mut self,
        owner: usize,
        label: &'static str,
        target: &'a str,
        kind: TargetKind,
    ) {
        if !self.edge(owner, label, target) {
            self.missing.push(MissingEdge {
                owner,
                label,
                target,
                kind,
            });
        }
    }

    // Declared edges exist before negation. Their endpoints are reachable
    // through traversal only, never as starting shapes or by ID lookup.
    fn link_declared(&mut self, failures: Option<&'a BTreeMap<String, MemberTargetFailure>>) {
        let mut edges = std::mem::take(&mut self.missing);
        let mut data_requirements = BTreeMap::new();
        for edge in &mut edges {
            if edge.target.is_empty()
                && let VertexId::Known(member) = &self.nodes[edge.owner].id
                && let Some(MemberTargetFailure::Unresolved(target)) =
                    failures.and_then(|map| map.get(member))
            {
                edge.target = target;
            }
            let MissingEdge { target, kind, .. } = *edge;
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
        let mut missing_targets = BTreeMap::new();
        for MissingEdge {
            owner,
            label,
            target,
            mut kind,
        } in edges
        {
            if target.is_empty() {
                // Rejected member spellings imply no usable target identity.
                let dest = self.placeholder(VertexId::Anonymous, kind);
                self.link(owner, label, dest);
                if let VertexId::Known(member) = &self.nodes[owner].id
                    && matches!(
                        failures.and_then(|map| map.get(member)),
                        Some(MemberTargetFailure::Rejected)
                    )
                {
                    self.rejected_member_edges.push((owner, dest));
                }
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
                .or_insert_with(|| self.placeholder(VertexId::Known(target.into()), kind));
            // A compatible member reference may have created this vertex first.
            if label == "mixin" && self.nodes[dest].required_trait.is_none() {
                self.open_trait_sources.push(dest);
                self.require_trait(dest, crate::mixins::MIXIN);
            }
            self.link(owner, label, dest);
        }
    }

    pub(super) fn with_inherited_edges(&self, unavailable: &BTreeSet<&str>) -> Option<Self> {
        if unavailable.is_empty() {
            return None;
        }
        let mut graph = self.clone();
        graph.independent = OnceCell::new();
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
        (graph.nodes.len() != self.nodes.len()).then_some(graph)
    }

    fn require_trait(&mut self, index: usize, id: &'static str) {
        self.has_required_traits = true;
        self.nodes_mut()[index].required_trait = Some(id);
        let _ = self.edge(index, "trait", id);
    }

    fn placeholder(&mut self, id: VertexId, kind: TargetKind) -> usize {
        let dest = self.nodes.len();
        let kind = match kind {
            TargetKind::Shape(kind) => kind,
            TargetKind::Error => {
                // Operation and service errors require @error, but the
                // relationship says nothing about its client/server value.
                self.push(id, "structure", None);
                self.has_missing_errors = true;
                self.require_trait(dest, crate::operation::ERROR);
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
            self.nodes_mut()[index].unresolved_member = self.nodes[index].forward.is_empty();
        }
    }

    fn connect(&mut self, id: &str, shape: &'a ResolvedShape) {
        let source = self.ids[id];
        if let Some(entity) = shape.entity() {
            if let EntityRef::Service(service) = entity {
                self.nodes_mut()[source].version =
                    Some(service.version.as_deref().unwrap_or_default());
            }
            for edge in entity.relationships() {
                let label = relationship_label(edge.role);
                self.relationship(source, label, edge.target, target_kind(label));
            }
            return;
        }
        match shape {
            ResolvedShape::Operation(op) => {
                for (role, target) in op.relationships().filter(|&(_, id)| id != crate::UNIT) {
                    let label = relationship_label(role);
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

fn relationship_label(role: &'static str) -> &'static str {
    match role {
        "errors" => "error",
        "operations" => "operation",
        "resources" => "resource",
        "identifiers" => "identifier",
        "properties" => "property",
        "collectionOperations" => "collectionOperation",
        lifecycle => lifecycle,
    }
}
