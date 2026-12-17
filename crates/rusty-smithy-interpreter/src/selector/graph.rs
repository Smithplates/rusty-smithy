use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::convert::Infallible;
use std::ops::Range;
use std::rc::Rc;

use crate::{
    DiagnosticKind, ENUM_VALUE, EntityRef, MetadataValue as Value, Model, ResolvedShape, Traits,
    entity::ResourceBindingReport, prelude, shape_id::ShapeId, target::MemberTargetFailure,
};

use super::{Evidence, is_kind};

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
    label_target(label).expect("declared relationship has a target kind")
}

fn label_target(label: &str) -> Option<TargetKind> {
    Some(TargetKind::Shape(match label {
        "input" | "output" => "structure",
        "error" => return Some(TargetKind::Error),
        "member" => "member",
        "resource" => "resource",
        "identifier" => return Some(TargetKind::StringFamily),
        "" | "property" => "dataType",
        "operation" | "collectionOperation" | "instanceOperation" => "operation",
        _ if rusty_smithy_ast::Lifecycle::from_keyword(label).is_some() => "operation",
        _ => return None,
    }))
}

pub(super) fn permits_destination(labels: &[&str], kind: &str, input: bool, owner: bool) -> bool {
    if kind == "member" {
        return owner && (labels.is_empty() || labels.contains(&"member"));
    }
    labels.is_empty()
        || labels.iter().any(|&label| match label {
            "mixin" => input, // A mixin has the same kind as its consumer.
            "trait" => crate::traits::can_define_trait(kind),
            "bound" => matches!(kind, "service" | "resource"),
            _ => match label_target(label) {
                Some(TargetKind::Shape(target)) => is_kind(kind, target),
                Some(TargetKind::Error) => kind == "structure",
                Some(TargetKind::StringFamily) => is_kind(kind, "string"),
                None => false,
            },
        })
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
    pub nodes: Vec<Vertex<'a>>,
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
    resource_views: BTreeMap<usize, Range<usize>>,
    resource_origins: Vec<usize>,
}

type Edge = (usize, &'static str, usize);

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
                graph.nodes[index].traits = Some(Cow::Owned(view));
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
                self.nodes[i].settled_traits = Some(settled);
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
            groups.entry((node.kind, owner)).or_default().0.push(i);
        }
        for &i in &self.trait_definitions {
            let node = &self.nodes[i];
            let VertexId::Known(id) = &node.id else {
                continue;
            };
            let rule = node
                .traits
                .as_deref()
                .and_then(super::constraint)
                .and_then(|text| super::parser::parse(text).ok());
            for (&(kind, owner), (_, traits)) in &mut groups {
                if rule
                    .as_ref()
                    .is_none_or(|rule| rule.permits_output(kind, owner))
                {
                    let _ = traits.insert(id.clone(), node.kind == "document");
                }
            }
        }
        for (indices, traits) in groups.into_values() {
            let traits = Rc::new(traits);
            for i in indices {
                self.nodes[i].eligible_traits = Some(Rc::clone(&traits));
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
        let scopes = valid
            .as_ref()
            .unwrap_or(self)
            .binding_scopes(model, order.as_ref());
        let mut valid = valid.or_else(|| (!scopes.is_empty()).then(|| self.clone()))?;
        valid.scope_resource_paths(scopes);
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

    fn containment_evidence(
        &self,
        model: &Model,
        mut mark_uncertain: impl FnMut(usize, &'static str, Option<usize>),
    ) -> Option<BTreeMap<usize, usize>> {
        let mut has_duplicate_resources = false;
        let Ok(order) = model.check_containment(&mut |id, edge, kind| {
            if matches!(kind, DiagnosticKind::ResourceCycle(_)) {
                mark_uncertain(self.ids[id], "resource", self.ids.get(edge.target).copied());
            } else {
                has_duplicate_resources = true;
            }
            Ok::<_, Infallible>(())
        });
        has_duplicate_resources.then(|| {
            order
                .into_iter()
                .rev()
                .enumerate()
                .map(|(rank, id)| (self.ids[id], rank))
                .collect()
        })
    }

    fn binding_scopes(
        &self,
        model: &Model,
        order: Option<&BTreeMap<usize, usize>>,
    ) -> Vec<(usize, BTreeSet<Edge>)> {
        let mut scopes = Vec::new();
        for (id, shape) in &model.shapes {
            if let ResolvedShape::Service(service) = shape {
                let owner = self.ids[id];
                let mut rejected = self.rejected_operation_bindings(model, id, service);
                if let Some(order) = order {
                    self.reject_duplicate_resources(owner, order, &mut rejected);
                }
                if !rejected.is_empty() {
                    scopes.push((owner, rejected));
                }
            }
        }
        scopes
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

    fn scope_resource_paths(&mut self, scopes: Vec<(usize, BTreeSet<Edge>)>) {
        let mut variants = BTreeMap::<_, Vec<_>>::new();
        let mut paths = Vec::new();
        for (service, rejected) in scopes {
            let mut affected: Vec<_> = rejected
                .iter()
                .map(|&(owner, _, _)| owner)
                .filter(|&owner| owner != service)
                .collect();
            if !affected.is_empty() {
                let mut reachable = BTreeSet::new();
                let mut pending = vec![service];
                while let Some(owner) = pending.pop() {
                    if owner < self.root_count && reachable.insert(owner) {
                        pending.extend(self.neighbors(
                            owner,
                            false,
                            &["resource"],
                            Evidence::ORDINARY,
                        ));
                    }
                }
                let mut component = BTreeSet::new();
                while let Some(resource) = affected.pop() {
                    if resource != service
                        && reachable.contains(&resource)
                        && component.insert(resource)
                    {
                        affected.extend(self.neighbors(
                            resource,
                            true,
                            &["resource"],
                            Evidence::ORDINARY,
                        ));
                        affected.extend(self.neighbors(
                            resource,
                            false,
                            &["resource"],
                            Evidence::ORDINARY,
                        ));
                    }
                }
                for resource in component {
                    variants.entry(resource).or_default().push(service);
                }
            }
            paths.push((service, rejected));
        }
        // Keep both directions of resource traversal in the affected part
        // of the closure. Other resources and operation targets stay shared.
        let mut resources_by_service = BTreeMap::<_, BTreeMap<_, _>>::new();
        for (resource, services) in variants {
            let start = self.nodes.len();
            for service in services {
                let mut vertex = self.nodes[resource].clone();
                vertex.forward.clear();
                vertex.reverse.clear();
                let _ = resources_by_service
                    .entry(service)
                    .or_default()
                    .insert(resource, self.nodes.len());
                self.nodes.push(vertex);
                self.resource_origins.push(resource);
            }
            let _ = self
                .resource_views
                .insert(resource, start..self.nodes.len());
        }
        for (service, rejected) in paths {
            let resources = resources_by_service.remove(&service).unwrap_or_default();
            self.link_scoped_paths(service, &resources, &rejected);
        }
    }

    fn link_scoped_paths(
        &mut self,
        service: usize,
        resources: &BTreeMap<usize, usize>,
        rejected: &BTreeSet<Edge>,
    ) {
        for (&original, &scoped) in resources {
            for (label, dest) in self.nodes[original].forward.clone() {
                let target = if label == "resource" {
                    resources.get(&dest).copied().unwrap_or(dest)
                } else {
                    dest
                };
                self.link(scoped, label, target);
                if rejected.contains(&(original, label, dest))
                    || self.uncertain_edges.contains(&(original, label, dest))
                {
                    let _ = self.uncertain_edges.insert((scoped, label, target));
                }
            }
        }
        self.uncertain_edges.extend(
            rejected
                .iter()
                .copied()
                .filter(|&(owner, _, _)| owner == service),
        );
        for (label, dest) in self.nodes[service].forward.clone() {
            if label == "resource"
                && let Some(&scoped) = resources.get(&dest)
            {
                self.nodes[service]
                    .forward
                    .retain(|&edge| edge != (label, dest));
                self.nodes[dest]
                    .reverse
                    .retain(|&edge| edge != (label, service));
                self.link(service, label, scoped);
                if self.uncertain_edges.contains(&(service, label, dest)) {
                    let _ = self.uncertain_edges.insert((service, label, scoped));
                }
            }
        }
    }

    pub(super) fn resource_origin(&self, index: usize) -> usize {
        let start = self.scoped_vertices().start;
        index
            .checked_sub(start)
            .and_then(|offset| self.resource_origins.get(offset).copied())
            .unwrap_or(index)
    }

    pub(super) fn root_starts(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.root_count).chain(self.scoped_vertices())
    }

    pub(super) fn resource_views(&self, index: usize) -> Option<Range<usize>> {
        self.resource_views
            .get(&self.resource_origin(index))
            .cloned()
    }

    pub(super) fn scoped_vertices(&self) -> Range<usize> {
        let start = self
            .resource_views
            .values()
            .next()
            .map_or(0, |views| views.start);
        start..start + self.resource_origins.len()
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
        let node = &self.nodes[index];
        // `bound` follows incoming resource bindings in either direction.
        let owners = (node.kind == "resource" && labels.contains(&"bound"))
            .then_some(&node.reverse)
            .into_iter()
            .flatten()
            .filter(move |&&(label, next)| {
                label == "resource" && self.edge_is_evidence(index, label, next, true, evidence)
            });
        let additional_traits = (labels.contains(&"trait") && evidence.allows_inherited_traits())
            .then(|| self.possible_traits(index, reverse))
            .into_iter()
            .flatten();
        node.edges(reverse)
            .iter()
            .filter(move |&&(label, next)| {
                is_selected_label(node.kind, label, labels)
                    && self.edge_is_evidence(index, label, next, reverse, evidence)
            })
            .chain(owners)
            .map(|&(_, next)| next)
            .chain(additional_traits)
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
        self.nodes[index].required_trait = Some(id);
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
            self.nodes[index].unresolved_member = self.nodes[index].forward.is_empty();
        }
    }

    fn connect(&mut self, id: &str, shape: &'a ResolvedShape) {
        let source = self.ids[id];
        if let Some(entity) = shape.entity() {
            if let EntityRef::Service(service) = entity {
                self.nodes[source].version = Some(service.version.as_deref().unwrap_or_default());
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
