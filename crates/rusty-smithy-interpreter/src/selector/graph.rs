use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::convert::Infallible;
use std::rc::Rc;

use rusty_smithy_ast::Lifecycle;

use super::{Evidence, is_kind, kinds::Kind};
use crate::{
    DiagnosticKind, ENUM_VALUE, EntityRef, MetadataValue as Value, Model, ResolvedShape, Traits,
    aggregate::{collection_member_names, is_map_key},
    entity::ResourceBindingReport,
    prelude,
    shape_id::ShapeId,
    target::MemberTargetFailure,
};

pub(super) const SYNTHETIC_ENUM: &str = "smithy.synthetic#enum";

fn enum_definition(member: &Vertex<'_>, recovery: Option<&super::Recovery<'_>>) -> Option<Value> {
    let VertexId::Known(id) = &member.id else {
        return None;
    };
    let traits = member.traits.as_deref()?;
    // The selector-only entry can keep its known name when the effective
    // wire value is unavailable. Null marks that required, unknown field.
    let value = match traits.get(ENUM_VALUE) {
        _ if recovery
            .and_then(|r| r.settled_traits.get(id.as_ref()))
            .is_some_and(|settled| !settled.contains(ENUM_VALUE)) =>
        {
            Value::Null
        }
        Some(Value::String(value)) => Value::String(value.clone()),
        _ if recovery.is_some() => Value::Null,
        _ => return None,
    };
    let mut fields = Traits::from([
        (
            "name".into(),
            Value::String(ShapeId::split(id).member?.into()),
        ),
        ("value".into(), value),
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

fn is_enum(kind: &str) -> bool {
    matches!(kind, "enum" | "intEnum")
}

pub(super) fn requires_members(kind: &str) -> bool {
    is_enum(kind) || kind == "union" || !collection_member_names(kind).is_empty()
}

fn has_member_targets(kind: &str) -> bool {
    !is_enum(kind)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TargetKind {
    Shape(&'static str),
    StringFamily,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EdgeLabel {
    Target,
    Member,
    Trait,
    Mixin,
    Input,
    Output,
    Error,
    Resource,
    Identifier,
    Property,
    Operation,
    CollectionOperation,
    Lifecycle(Lifecycle),
}

impl EdgeLabel {
    fn as_str(self) -> &'static str {
        match self {
            Self::Target => "",
            Self::Member => "member",
            Self::Trait => "trait",
            Self::Mixin => "mixin",
            Self::Input => "input",
            Self::Output => "output",
            Self::Error => "error",
            Self::Resource => "resource",
            Self::Identifier => "identifier",
            Self::Property => "property",
            Self::Operation => "operation",
            Self::CollectionOperation => "collectionOperation",
            Self::Lifecycle(role) => role.keyword(),
        }
    }
}

fn target_kind(label: EdgeLabel) -> TargetKind {
    RELATIONSHIPS
        .iter()
        .find(|(name, _, _)| *name == label)
        .expect("declared relationship has a target kind")
        .2
}

fn member_target_kind(owner: &str, name: &str) -> TargetKind {
    if is_map_key(owner, name) {
        TargetKind::StringFamily
    } else {
        target_kind(EdgeLabel::Target)
    }
}

const RELATIONSHIPS: &[(EdgeLabel, &[&str], TargetKind)] = {
    use EdgeLabel as Label;
    use TargetKind::{Shape, StringFamily};
    const fn lifecycle(role: Lifecycle) -> (Label, &'static [&'static str], TargetKind) {
        (Label::Lifecycle(role), &["resource"], Shape("operation"))
    }
    &[
        (Label::Input, &["operation"], Shape("structure")),
        (Label::Output, &["operation"], Shape("structure")),
        (Label::Error, &["operation", "service"], TargetKind::Error),
        (
            Label::Member,
            &["aggregateType", "enum", "intEnum"],
            Shape("member"),
        ),
        (Label::Resource, &["service", "resource"], Shape("resource")),
        (Label::Identifier, &["resource"], StringFamily),
        (Label::Target, &["member"], Shape("dataType")),
        (Label::Property, &["resource"], Shape("dataType")),
        (
            Label::Operation,
            &["service", "resource"],
            Shape("operation"),
        ),
        (
            Label::CollectionOperation,
            &["resource"],
            Shape("operation"),
        ),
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
                let target_kind = if label == EdgeLabel::Target && source.is_map_key {
                    TargetKind::StringFamily
                } else {
                    dest
                };
                let compatible = match target_kind {
                    TargetKind::Shape("member") => {
                        source.has_members && target.owner == Some(source.name)
                    }
                    TargetKind::Shape(kind) => is_kind(target.name, kind),
                    TargetKind::Error => target.name == "structure",
                    TargetKind::StringFamily => is_kind(target.name, "string"),
                };
                if compatible
                    && (label != EdgeLabel::Target || source.owner.is_some_and(has_member_targets))
                {
                    edges.push((i, label.as_str(), j));
                }
            }
        }
    }
    edges
}

#[derive(Clone, Copy)]
struct MissingEdge<'a> {
    owner: usize,
    label: EdgeLabel,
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
    Known(Rc<str>),
    InheritedMember(Rc<str>),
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
    pub incomplete_enum_members: bool,
    forward: Vec<(EdgeLabel, usize)>,
    reverse: Vec<(EdgeLabel, usize)>,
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

    pub(super) fn edges(
        &self,
        reverse: bool,
    ) -> impl ExactSizeIterator<Item = (&'static str, usize)> {
        let edges = if reverse {
            &self.reverse
        } else {
            &self.forward
        };
        edges.iter().map(|&(label, index)| (label.as_str(), index))
    }
}

#[derive(Clone, Default)]
pub(super) struct Graph<'a> {
    pub nodes: Rc<Vec<Vertex<'a>>>,
    pub ids: Rc<HashMap<Rc<str>, usize>>,
    independent: OnceCell<Vec<bool>>,
    pub root_count: usize,
    pub has_missing_errors: bool,
    pub has_required_traits: bool,
    pub open_trait_sources: Vec<usize>,
    trait_definitions: Vec<usize>,
    pub has_optional_errors: bool,
    pub string_targets: Vec<usize>,
    pub uncertain_edges: BTreeSet<Edge>,
    declared_operations: Vec<(usize, usize)>,
    rejected_member_edges: Vec<Edge>,
    missing: Vec<MissingEdge<'a>>,
    root_scopes: BTreeMap<usize, usize>,
    scope_rejections: Vec<Rc<ScopeRejections>>,
    containment: Rc<ContainmentIndex>,
    service_checks: ReverseChecks,
    resource_checks: ReverseChecks,
    reverse_contexts: RefCell<ReverseContexts>,
}

type Edge = (usize, &'static str, usize);
type BindingScopes = BTreeMap<usize, Rc<BTreeSet<Edge>>>;

enum ScopeRejections {
    Known(Rc<BTreeSet<Edge>>),
    Resource {
        root: usize,
        edges: OnceCell<Rc<BTreeSet<Edge>>>,
    },
}

#[derive(Default)]
struct ContainmentIndex {
    ranks: BTreeMap<usize, usize>,
    shared_children: BTreeSet<usize>,
}

#[derive(Clone, Default)]
struct ReverseChecks {
    candidates: BTreeSet<usize>,
    observed: RefCell<BTreeSet<usize>>,
    active: BTreeSet<usize>,
    rejections: BTreeMap<Edge, BTreeSet<usize>>,
}

impl ReverseChecks {
    fn index(&mut self, scope: usize, rejected: &BTreeSet<Edge>) {
        for &edge in rejected {
            let _ = self.rejections.entry(edge).or_default().insert(scope);
        }
    }

    fn observe(&self, scope: usize) {
        if self.candidates.contains(&scope) && !self.active.contains(&scope) {
            let _ = self.observed.borrow_mut().insert(scope);
        }
    }

    fn activate_observed(&mut self) -> bool {
        let observed = self.observed.get_mut();
        let changed = !observed.is_empty();
        self.active.append(observed);
        changed
    }

    fn record(&self, edge: Edge, history: &mut ReverseHistory) {
        if let Some(rejected) = self.rejections.get(&edge) {
            // Keep exact exclusions only for destinations visited by this query.
            for &scope in rejected {
                if self.active.contains(&scope) {
                    history.exclusions.exclude(scope);
                } else {
                    history.deferred = true;
                }
            }
        }
    }

    fn allows(&self, scope: usize, history: &ReverseHistory) -> bool {
        if history.deferred {
            self.observe(scope);
        }
        !history.exclusions.blocks(scope)
    }
}

#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Traversal {
    scope: Scope,
    // Each destination checks the same prefix without choosing it for
    // sibling predicates or the continuation.
    resource_history: ReverseHistory,
    service_history: ReverseHistory,
}

#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
struct ReverseHistory {
    exclusions: Exclusions,
    deferred: bool,
}

impl ReverseHistory {
    fn is_clear(&self) -> bool {
        self.exclusions == Exclusions::Clear && !self.deferred
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Scope {
    #[default]
    Unscoped,
    Provisional(usize),
    Established(usize),
}

impl Scope {
    fn provisional(scope: usize) -> Self {
        if scope == 0 {
            Self::Unscoped
        } else {
            Self::Provisional(scope)
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Exclusions {
    #[default]
    Clear,
    Exact(Rc<BTreeSet<usize>>),
    Overflow,
}

impl Exclusions {
    fn exclude(&mut self, scope: usize) {
        match self {
            Self::Clear => *self = Self::Exact(Rc::new(BTreeSet::from([scope]))),
            Self::Exact(blocked) if !blocked.contains(&scope) => {
                let _ = Rc::make_mut(blocked).insert(scope);
            }
            Self::Exact(_) | Self::Overflow => {}
        }
    }

    fn blocks(&self, scope: usize) -> bool {
        scope != 0
            && match self {
                Self::Clear => false,
                Self::Exact(blocked) => blocked.contains(&scope),
                Self::Overflow => true,
            }
    }
}

// Reserve one exact slot for the empty history. Bound new histories before
// interning, including those built inside an error layer or union arm.
const EXACT_HISTORIES: usize = 4;
type ReversePosition = (usize, Scope, bool, bool);
type PositionHistories = [BTreeSet<Rc<BTreeSet<usize>>>; 2];

#[derive(Clone, Default)]
struct ReverseContexts {
    ids: BTreeMap<Traversal, usize>,
    values: Vec<Traversal>,
    histories: BTreeMap<ReversePosition, PositionHistories>,
}

impl ReverseContexts {
    fn bound_history(&mut self, origin: usize, traversal: &mut Traversal) {
        let resources = &mut traversal.resource_history;
        let services = &mut traversal.service_history;
        if !matches!(resources.exclusions, Exclusions::Exact(_))
            && !matches!(services.exclusions, Exclusions::Exact(_))
        {
            return;
        }
        let histories = self
            .histories
            .entry((
                origin,
                traversal.scope,
                resources.deferred,
                services.deferred,
            ))
            .or_default();
        for (history, seen) in [resources, services].into_iter().zip(histories) {
            let Exclusions::Exact(blocked) = &history.exclusions else {
                continue;
            };
            if seen.contains(blocked) {
                continue;
            }
            if seen.len() < EXACT_HISTORIES - 1 {
                let _ = seen.insert(Rc::clone(blocked));
            } else {
                history.exclusions = Exclusions::Overflow;
            }
        }
    }
}

struct ContainmentOrder {
    resources: Vec<usize>,
    ranks: BTreeMap<usize, usize>,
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

fn prelude_vertex_count() -> usize {
    prelude::SHAPES
        .iter()
        .map(|shape| 1 + shape.members.len())
        .sum()
}

// Root indexing appends each shape immediately before its members.
fn declared_slots(model: &Model) -> impl Iterator<Item = (usize, &str, &ResolvedShape)> {
    model
        .shapes
        .iter()
        .scan(prelude_vertex_count(), |slot, (id, shape)| {
            let root = *slot;
            *slot += 1 + shape.members().len();
            Some((root, id.as_str(), shape))
        })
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

    fn index_roots(model: &'a Model) -> Self {
        let declared = model.shapes.values().map(|shape| 1 + shape.members().len());
        let capacity = prelude_vertex_count() + declared.sum::<usize>();
        let mut graph = Self {
            nodes: Rc::new(Vec::with_capacity(capacity)),
            ids: Rc::new(HashMap::with_capacity(capacity)),
            ..Self::default()
        };
        let mut member_id = String::new();
        for shape in prelude::SHAPES {
            let id = format!("smithy.api#{}", shape.name);
            graph.add(&id, shape.kind, model);
            graph.index_members(
                &id,
                shape.members.iter().map(|member| member.name),
                &mut member_id,
                model,
            );
        }
        for (id, shape) in &model.shapes {
            graph.add(id, shape.keyword(), model);
            graph.index_members(
                id,
                shape.members().iter().map(|member| member.name.as_str()),
                &mut member_id,
                model,
            );
        }
        graph.root_count = graph.nodes.len();
        graph
    }

    pub(super) fn new(model: &'a Model, recovery: Option<&'a super::Recovery<'_>>) -> Self {
        let mut graph = Self::index_roots(model);
        let mut slot = 0;
        for shape in prelude::SHAPES {
            let owner = graph.indexed_vertex(slot);
            for (position, member) in shape.members.iter().enumerate() {
                let index = graph.indexed_vertex(slot + 1 + position);
                let target = has_member_targets(shape.kind).then_some(member.target);
                graph.link_member(owner, index, member.name, target);
            }
            slot += 1 + shape.members.len();
        }
        for (slot, id, shape) in declared_slots(model) {
            let owner = graph.indexed_vertex(slot);
            if let Some(parents) = model.mixins.get(id) {
                for parent in parents {
                    graph.relationship(
                        owner,
                        EdgeLabel::Mixin,
                        parent,
                        TargetKind::Shape(shape.keyword()),
                    );
                }
            }
            graph.connect(owner, slot, shape);
            if shape.keyword() == "enum"
                && recovery.is_some_and(|r| r.unavailable_mixins.contains(id))
            {
                graph.nodes_mut()[owner].incomplete_enum_members = true;
            }
        }
        for index in 0..graph.nodes.len() {
            let Some(Cow::Borrowed(traits)) = graph.nodes[index].traits else {
                continue;
            };
            if traits.contains_key(super::TRAIT) {
                graph.trait_definitions.push(index);
            }
            for id in traits.keys() {
                let _ = graph.edge(index, EdgeLabel::Trait, id);
            }
            // The synthetic enum key has no model edge.
            if graph.nodes[index].kind == "enum"
                && let Some(items) = graph
                    .neighbors(index, false, &["member"], Evidence::ORDINARY)
                    .map(|i| {
                        let partial =
                            recovery.filter(|_| graph.nodes[index].incomplete_enum_members);
                        enum_definition(&graph.nodes[i], partial)
                    })
                    .collect::<Option<Vec<_>>>()
            {
                let mut view = traits.clone();
                drop(view.insert(SYNTHETIC_ENUM.into(), Value::Array(items)));
                graph.nodes_mut()[index].traits = Some(Cow::Owned(view));
            }
        }
        if let Some(recovery) = recovery {
            graph.link_recovery_members(recovery.unavailable_mixins);
            for (owner, errors) in recovery.missing_errors {
                if let Some(&source) = graph.ids.get(owner.as_str()) {
                    for target in errors {
                        graph.missing.push(MissingEdge {
                            owner: source,
                            label: EdgeLabel::Error,
                            target,
                            kind: TargetKind::Error,
                        });
                    }
                }
            }
        }
        graph.link_declared(recovery.map(|r| r.member_target_failures));
        graph.open_traits(recovery);
        if let Some(recovery) = recovery.filter(|r| r.service.is_none()) {
            for dest in graph.root_count..graph.nodes.len() {
                for (label, owner) in graph.nodes[dest].edges(true) {
                    if label == "operation" && graph.nodes[owner].kind == "service" {
                        graph.declared_operations.push((owner, dest));
                    }
                }
            }
            if !graph.declared_operations.is_empty() && !recovery.member_case_conflicts.is_empty() {
                graph.record_member_case_conflicts(model, recovery);
            }
        }
        graph
    }

    fn indexed_id(&self, slot: usize) -> &str {
        let VertexId::Known(id) = &self.nodes[slot].id else {
            unreachable!("indexed declarations have known IDs");
        };
        id
    }

    fn indexed_vertex(&self, slot: usize) -> usize {
        if self.ids.len() == self.root_count {
            slot
        } else {
            // Duplicate spellings use the last indexed vertex for every occurrence.
            self.ids[self.indexed_id(slot)]
        }
    }

    fn open_traits(&mut self, recovery: Option<&'a super::Recovery<'_>>) {
        for (id, settled) in recovery.into_iter().flat_map(|r| r.settled_traits) {
            if let Some(&i) = self.ids.get(id.as_str()) {
                self.nodes_mut()[i].settled_traits = Some(settled);
                self.open_trait_sources.push(i);
            }
        }
        self.index_eligible_traits(0);
    }

    fn index_eligible_traits(&mut self, first_source: usize) {
        let sources = &self.open_trait_sources[first_source..];
        if sources.is_empty() {
            return;
        }
        self.has_required_traits = true;
        // Parse each definition once; members with different owner kinds
        // can inherit different traits even though their vertex kinds match.
        let mut groups = BTreeMap::<_, (Vec<usize>, BTreeMap<String, bool>)>::new();
        for &i in sources {
            let node = &self.nodes[i];
            let owner = self.member_owner_kind(node);
            let map_key = matches!(&node.id, VertexId::Known(id)
                if owner.is_some_and(|kind| is_map_key(kind, ShapeId::split(id).member.unwrap_or_default())));
            let kind = Kind {
                name: node.kind,
                owner,
                has_members: node.edges(false).any(|(label, _)| label == "member"),
                is_map_key: map_key,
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
                    let _ = traits.insert(id.as_ref().to_owned(), node.kind == "document");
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

    fn record_member_case_conflicts(&mut self, model: &Model, recovery: &super::Recovery<'_>) {
        for (slot, id, shape) in declared_slots(model) {
            let Some(positions) = recovery.member_case_conflicts.get(id) else {
                continue;
            };
            let members = shape.members();
            // Caller-edited ASTs can repeat an exact name. These occurrences
            // share a vertex, so keep edges supported by the accepted member.
            let accepted: BTreeMap<_, _> = members
                .iter()
                .enumerate()
                .filter(|(index, _)| !positions.contains(index))
                .map(|(_, member)| (member.name.as_str(), member.target.as_str()))
                .collect();
            let rejected: BTreeMap<_, _> = positions
                .iter()
                .map(|&index| (members[index].name.as_str(), slot + 1 + index))
                .collect();
            for (name, member_slot) in rejected {
                let source = self.indexed_vertex(member_slot);
                let supported = accepted.get(name).map(|&target| {
                    if target.is_empty()
                        && let Some(
                            MemberTargetFailure::Unresolved(target)
                            | MemberTargetFailure::Restricted(target),
                        ) = recovery
                            .member_target_failures
                            .get(self.indexed_id(member_slot))
                    {
                        target.as_str()
                    } else {
                        target
                    }
                });
                if supported.is_none() {
                    let owner = self.indexed_vertex(slot);
                    self.rejected_member_edges.push((owner, "member", source));
                }
                self.rejected_member_edges.extend(
                    self.nodes[source]
                        .edges(false)
                        .filter(|&(label, dest)| {
                            label.is_empty()
                                && supported.is_none_or(|target| match &self.nodes[dest].id {
                                    VertexId::Known(id) | VertexId::InheritedMember(id) => {
                                        id.as_ref() != target
                                    }
                                    VertexId::Anonymous => !target.is_empty(),
                                })
                        })
                        .map(|(_, dest)| (source, "", dest)),
                );
            }
        }
    }

    pub(super) fn member_owner_kind(&self, member: &Vertex<'_>) -> Option<&'static str> {
        member
            .edges(true)
            .find_map(|(label, i)| (label == "member").then_some(self.nodes[i].kind))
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
        for (slot, id, shape) in declared_slots(model) {
            let namespace = crate::mixins::namespace(id);
            let source = self.indexed_vertex(slot);
            if let Some(entity) = shape.entity() {
                if model.forbids_entity_relationships(id, entity) {
                    for (label, dest) in self.nodes[source].edges(false) {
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
                            source,
                            relationship_label(edge.role).as_str(),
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
                            source,
                            relationship_label(role).as_str(),
                            self.ids.get(target).copied(),
                        );
                    }
                }
            } else if has_member_targets(shape.keyword()) {
                for (position, member) in shape.members().iter().enumerate() {
                    if let Some(&dest) = self.ids.get(member.target.as_str())
                        && model
                            .eligible_member_target_kind(id, shape, member)
                            .is_none()
                    {
                        mark_uncertain(self.indexed_vertex(slot + 1 + position), "", Some(dest));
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
                .extend(self.rejected_member_edges.iter().copied());
        }
        let (scopes, direct) = valid
            .as_ref()
            .unwrap_or(self)
            .binding_scopes(model, order.as_ref().map(|order| &order.ranks));
        let mut valid = valid.or_else(|| {
            (!scopes.is_empty() || !direct.is_empty() || order.is_some()).then(|| self.clone())
        })?;
        valid.uncertain_edges.extend(direct);
        valid.install_scopes(scopes);
        valid.independent = OnceCell::new();
        if let Some(order) = order {
            valid.plan_resource_scopes(order);
        }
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
                    let _ = self.service_checks.candidates.insert(scope);
                } else {
                    let _ = self.resource_checks.candidates.insert(scope);
                }
            }
        }
        // Equal exclusions have identical traversal behavior. Joining their
        // frontiers avoids walking a shared endpoint once per service.
        let empty = Rc::new(ScopeRejections::Known(Rc::default()));
        self.scope_rejections.resize(equivalent.len(), empty);
        for (rejected, scope) in equivalent {
            for checks in [&mut self.service_checks, &mut self.resource_checks] {
                if checks.candidates.contains(&scope) {
                    checks.index(scope, &rejected);
                }
            }
            self.scope_rejections[scope - 1] = Rc::new(ScopeRejections::Known(rejected));
        }
    }

    pub(super) fn activate_reverse_checks(&mut self) -> bool {
        let services_changed = self.service_checks.activate_observed();
        let observed = std::mem::take(self.resource_checks.observed.get_mut());
        let resources_changed = !observed.is_empty();
        for scope in observed {
            if matches!(
                &*self.scope_rejections[scope - 1],
                ScopeRejections::Resource { .. }
            ) {
                let rejected = Rc::clone(self.scope_edges(scope));
                self.resource_checks.index(scope, &rejected);
            }
            let _ = self.resource_checks.active.insert(scope);
        }
        let retry = services_changed || resources_changed;
        if retry {
            *self.reverse_contexts.get_mut() = ReverseContexts::default();
        }
        retry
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
        (!duplicates.is_empty()).then(|| {
            let resources: Vec<_> = order.into_iter().map(|id| self.ids[id.as_str()]).collect();
            let ranks = resources
                .iter()
                .rev()
                .enumerate()
                .map(|(i, &id)| (id, i))
                .collect();
            ContainmentOrder {
                resources,
                ranks,
                duplicates,
            }
        })
    }

    fn binding_scopes(
        &self,
        model: &Model,
        order: Option<&BTreeMap<usize, usize>>,
    ) -> (BindingScopes, BTreeSet<Edge>) {
        let mut scopes = BTreeMap::new();
        let mut direct = BTreeSet::new();
        for (id, shape) in &model.shapes {
            if matches!(shape, ResolvedShape::Service(_)) {
                let owner = self.ids[id.as_str()];
                let mut rejected = self.rejected_operation_bindings(owner);
                if let Some(order) = order {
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
        (scopes, direct)
    }

    fn plan_resource_scopes(&mut self, containment: ContainmentOrder) {
        // Only roots that can reach a reported duplicate can have a conflict.
        let mut pending: Vec<_> = containment.duplicates.iter().copied().collect();
        let mut affected = BTreeSet::new();
        while let Some(resource) = pending.pop() {
            if affected.insert(resource) {
                pending.extend(
                    self.eligible_resources(resource, true)
                        .filter(|parent| containment.ranks.contains_key(parent)),
                );
            }
        }
        for &root in containment
            .resources
            .iter()
            .filter(|id| affected.contains(id))
        {
            let (first, branches) = {
                let mut children = self
                    .eligible_resources(root, false)
                    .filter(|child| containment.ranks.contains_key(child));
                let Some(first) = children.next() else {
                    continue;
                };
                (first, children.next().is_some())
            };
            let scope = if branches {
                self.scope_rejections
                    .push(Rc::new(ScopeRejections::Resource {
                        root,
                        edges: OnceCell::new(),
                    }));
                let scope = self.scope_rejections.len();
                let _ = self.resource_checks.candidates.insert(scope);
                scope
            } else {
                self.root_scope(first)
            };
            if scope != 0 {
                let _ = self.root_scopes.insert(root, scope);
            }
        }
        // Only children with multiple eligible parents can acquire reverse
        // exclusions from resource scopes that have not been built yet.
        let shared_children = containment
            .resources
            .into_iter()
            .filter(|&id| self.eligible_resources(id, true).take(2).count() == 2)
            .collect();
        self.containment = Rc::new(ContainmentIndex {
            ranks: containment.ranks,
            shared_children,
        });
    }

    fn eligible_resources(&self, index: usize, reverse: bool) -> impl Iterator<Item = usize> + '_ {
        self.nodes[index]
            .edges(reverse)
            .filter_map(move |(label, next)| {
                let edge = if reverse {
                    (next, label, index)
                } else {
                    (index, label, next)
                };
                (label == "resource"
                    && self.nodes[next].kind == "resource"
                    && !self.uncertain_edges.contains(&edge))
                .then_some(next)
            })
    }

    fn reject_duplicate_resources(
        &self,
        root: usize,
        order: &BTreeMap<usize, usize>,
        rejected: &mut BTreeSet<Edge>,
    ) {
        // Direct bindings are already claimed. Visit the rest in the
        // validator's parent-first order, leaving out cycle back edges.
        let mut seen = BTreeSet::new();
        let mut pending = BTreeSet::new();
        for child in self.eligible_resources(root, false) {
            if let Some(&rank) = order.get(&child) {
                let _ = seen.insert(child);
                let _ = pending.insert((rank, child));
            }
        }
        while let Some((rank, parent)) = pending.pop_first() {
            for child in self.eligible_resources(parent, false) {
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

    fn rejected_operation_bindings(&self, root: usize) -> BTreeSet<Edge> {
        let mut reachable = self.closure(&BTreeSet::from([root]), Evidence::ORDINARY);
        let _ = reachable.insert(root);
        let mut owners = BTreeMap::new();
        let mut rejected = BTreeSet::new();
        // Graph indices for model shapes follow shape ID order, as in
        // check_service. Only eligible owners and roles can claim a binding.
        for owner in reachable {
            if !matches!(self.nodes[owner].kind, "service" | "resource") {
                continue;
            }
            for (label, dest) in self.nodes[owner].edges(false) {
                let edge = (owner, label, dest);
                if label != "trait"
                    && self.nodes[dest].kind == "operation"
                    && dest < self.root_count
                    && !self.uncertain_edges.contains(&edge)
                {
                    let first_owner = owners.entry(dest).or_insert(owner);
                    if *first_owner != owner {
                        let _ = rejected.insert(edge);
                    }
                }
            }
        }
        rejected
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
                            relationship_label(edge.role).as_str(),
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
                .map(|(_, target)| target.as_str())
                .collect();
            let owner = self.ids[id];
            // Unresolved targets are linked placeholders outside the ID index.
            for (label, dest) in self.nodes[owner].edges(false) {
                if label == "property"
                    && let VertexId::Known(target) = &self.nodes[dest].id
                    && !supported.contains(target.as_ref())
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
        self.neighbors_of_kind(index, reverse, labels, None, evidence)
    }

    pub(super) fn neighbors_of_kind<'b>(
        &'b self,
        index: usize,
        reverse: bool,
        labels: &'b [&str],
        kind: Option<&'b str>,
        evidence: Evidence,
    ) -> impl Iterator<Item = usize> + 'b {
        let layout = self.vertex_layout();
        let (origin, context) = layout.position(index);
        let node = &self.nodes[origin];
        let traversal = self.scoped_traversal(origin, context);
        let edges = node
            .edges(reverse)
            .filter(move |&(label, _)| is_selected_label(node.kind, label, labels))
            .map(move |(label, next)| (label, next, reverse));
        let owners = (node.kind == "resource" && labels.contains(&"bound"))
            .then(|| node.edges(true))
            .into_iter()
            .flatten()
            .filter(|&(label, _)| label == "resource")
            .map(|(label, next)| (label, next, true));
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
                if kind.is_some_and(|kind| !is_kind(self.nodes[next].kind, kind))
                    || (!evidence.include_excluded_edges && self.uncertain_edges.contains(&edge))
                {
                    return None;
                }
                let Some(traversal) = &traversal else {
                    return Some(next);
                };
                // Pin a resource scope only when an outgoing edge can use it.
                let (scope, scoped_rejections) = match traversal.scope {
                    Scope::Provisional(id) if !reverse => {
                        let rejected = self.scope_edges(id);
                        if rejected.is_empty() {
                            (Scope::Unscoped, None)
                        } else {
                            (Scope::Established(id), Some(rejected))
                        }
                    }
                    Scope::Established(id) if id != 0 => {
                        (traversal.scope, Some(self.scope_edges(id)))
                    }
                    _ => (traversal.scope, None),
                };
                if !evidence.include_excluded_edges
                    && scoped_rejections.is_some_and(|set| set.contains(&edge))
                {
                    return None;
                }
                let check_reverse = reverse && !evidence.include_excluded_edges;
                if self.nodes[next].kind == "service" {
                    if !check_reverse {
                        return Some(next);
                    }
                    let mut history = traversal.service_history.clone();
                    self.service_checks.record(edge, &mut history);
                    return self
                        .service_checks
                        .allows(self.root_scope(next), &history)
                        .then_some(next);
                }
                let mut next_traversal = traversal.clone();
                next_traversal.scope = scope;
                if reverse {
                    let scope = self.root_scope(next);
                    self.service_checks
                        .record(edge, &mut next_traversal.service_history);
                    self.resource_checks
                        .record(edge, &mut next_traversal.resource_history);
                    // Replay this prefix if it reaches a resource scope
                    // whose exclusions are not in the reverse index yet.
                    if label == "resource"
                        && self.resource_checks.active.len() < self.resource_checks.candidates.len()
                        && self.containment.shared_children.contains(&origin)
                    {
                        next_traversal.resource_history.deferred = true;
                    }
                    if check_reverse
                        && !self
                            .resource_checks
                            .allows(scope, &next_traversal.resource_history)
                    {
                        return None;
                    }
                    if self.nodes[next].kind == "resource"
                        && !matches!(next_traversal.scope, Scope::Established(_))
                    {
                        next_traversal.scope = Scope::provisional(scope);
                    }
                }
                Some(layout.index(next, self.context(next, next_traversal)))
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
            !self.nodes[index].edges(reverse).any(|edge| edge == ("trait", other))
                && matches!(&self.nodes[definition].id, VertexId::Known(id) if self.nodes[source].may_inherit(id))
        })
    }

    fn root_scope(&self, root: usize) -> usize {
        let Some(&scope) = self.root_scopes.get(&root) else {
            return 0;
        };
        match &*self.scope_rejections[scope - 1] {
            ScopeRejections::Resource { edges, .. }
                if edges.get().is_some_and(|set| set.is_empty()) =>
            {
                0
            }
            _ => scope,
        }
    }

    fn scope_edges(&self, scope: usize) -> &Rc<BTreeSet<Edge>> {
        match &*self.scope_rejections[scope - 1] {
            ScopeRejections::Known(edges) => edges,
            ScopeRejections::Resource { root, edges } => edges.get_or_init(|| {
                let mut rejected = BTreeSet::new();
                self.reject_duplicate_resources(*root, &self.containment.ranks, &mut rejected);
                Rc::new(rejected)
            }),
        }
    }

    fn scoped_traversal(&self, origin: usize, context: usize) -> Option<Traversal> {
        if !self.has_scopes() {
            return None;
        }
        let mut traversal = self.traversal(context);
        if self.nodes[origin].kind == "service" {
            traversal.scope = Scope::Established(self.root_scope(origin));
        }
        Some(traversal)
    }

    fn traversal(&self, context: usize) -> Traversal {
        let width = self.scope_rejections.len() + 1;
        if context < width {
            Traversal {
                scope: Scope::provisional(context),
                ..Traversal::default()
            }
        } else {
            self.reverse_contexts.borrow().values[context - width].clone()
        }
    }

    fn context(&self, origin: usize, mut traversal: Traversal) -> usize {
        if traversal.resource_history.is_clear() && traversal.service_history.is_clear() {
            match traversal.scope {
                Scope::Unscoped => return 0,
                Scope::Provisional(scope) => return scope,
                Scope::Established(_) => {}
            }
        }
        let mut contexts = self.reverse_contexts.borrow_mut();
        contexts.bound_history(origin, &mut traversal);
        if let Some(&context) = contexts.ids.get(&traversal) {
            return context;
        }
        let context = self.scope_rejections.len() + 1 + contexts.values.len();
        contexts.values.push(traversal.clone());
        let _ = contexts.ids.insert(traversal, context);
        context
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

    fn index_members<'b>(
        &mut self,
        owner: &str,
        names: impl ExactSizeIterator<Item = &'b str>,
        id: &mut String,
        model: &'a Model,
    ) {
        if names.len() == 0 {
            return;
        }
        id.clear();
        id.push_str(owner);
        id.push('$');
        let prefix = id.len();
        for name in names {
            id.truncate(prefix);
            id.push_str(name);
            self.add(id, "member", model);
        }
    }

    fn add(&mut self, id: &str, kind: &'static str, model: &'a Model) {
        let traits = model.schema_traits(id);
        let index = self.nodes.len();
        let entry = Rc::make_mut(&mut self.ids)
            .entry(id.into())
            .insert_entry(index);
        let id = Rc::clone(entry.key());
        self.push(VertexId::Known(id), kind, Some(traits));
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
            incomplete_enum_members: false,
            forward: Vec::new(),
            reverse: Vec::new(),
        });
    }

    fn edge(&mut self, source: usize, label: EdgeLabel, target: &str) -> bool {
        let Some(&dest) = self.ids.get(target) else {
            return false;
        };
        self.link(source, label, dest);
        true
    }

    fn link(&mut self, source: usize, label: EdgeLabel, dest: usize) {
        let nodes = self.nodes_mut();
        nodes[source].forward.push((label, dest));
        nodes[dest].reverse.push((label, source));
    }

    fn relationship(&mut self, owner: usize, label: EdgeLabel, target: &'a str, kind: TargetKind) {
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
                    failures.and_then(|map| map.get(member.as_ref()))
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
                let failure = match &self.nodes[owner].id {
                    VertexId::Known(member) => failures.and_then(|map| map.get(member.as_ref())),
                    _ => None,
                };
                // Keep the actual target for selectors without accepting the model edge.
                let dest = if let Some(MemberTargetFailure::Restricted(id)) = failure
                    && let Some(&dest) = self.ids.get(id.as_str())
                {
                    self.nodes_mut()[owner].unresolved_member = false;
                    dest
                } else {
                    self.placeholder(VertexId::Anonymous, kind)
                };
                self.link(owner, label, dest);
                if failure.is_some() {
                    self.rejected_member_edges
                        .push((owner, label.as_str(), dest));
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
            if label == EdgeLabel::Mixin && self.nodes[dest].required_trait.is_none() {
                self.open_trait_sources.push(dest);
                self.require_trait(dest, crate::mixins::MIXIN);
                if requires_members(self.nodes[dest].kind) {
                    self.link_inherited_members(dest);
                }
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
            let inherited: &[EdgeLabel] = match kind {
                "structure" => &[EdgeLabel::Member],
                _ if requires_members(kind)
                    && self.nodes[owner].edges(false).any(|(label, i)| {
                        label == "member" && matches!(self.nodes[i].id, VertexId::Known(_))
                    }) =>
                {
                    &[EdgeLabel::Member]
                }
                "service" => &[EdgeLabel::Operation, EdgeLabel::Resource, EdgeLabel::Error],
                "operation" => &[EdgeLabel::Error],
                _ => &[],
            };
            for &label in inherited {
                if label == EdgeLabel::Member {
                    graph.link_inherited_members(owner);
                } else {
                    let dest = graph.placeholder(VertexId::Anonymous, target_kind(label));
                    graph.link(owner, label, dest);
                }
            }
        }
        // A possible member must not make the owner's nonemptiness definite.
        graph.index_eligible_traits(self.open_trait_sources.len());
        (graph.nodes.len() != self.nodes.len()).then_some(graph)
    }

    fn link_recovery_members(&mut self, unavailable: &BTreeSet<&str>) {
        for &id in unavailable {
            let Some(&owner) = self.ids.get(id) else {
                continue;
            };
            let kind = self.nodes[owner].kind;
            if is_enum(kind) {
                self.retain_enum_value_keys(owner);
            }
            if !collection_member_names(kind).is_empty()
                || (requires_members(kind)
                    && !self.nodes[owner]
                        .edges(false)
                        .any(|(label, _)| label == "member"))
            {
                self.link_inherited_members(owner);
            }
        }
    }

    fn retain_enum_value_keys(&mut self, owner: usize) {
        let members: Vec<_> = self.nodes[owner]
            .edges(false)
            .filter_map(|(label, member)| (label == "member").then_some(member))
            .collect();
        for member in members {
            let node = &mut self.nodes_mut()[member];
            let Some(traits) = node.traits.as_mut() else {
                continue;
            };
            if traits.contains_key(ENUM_VALUE) {
                node.required_trait = Some(ENUM_VALUE);
                self.has_required_traits = true;
            } else {
                // The wire may be unsettled, but every enum member has the key.
                drop(traits.to_mut().insert(ENUM_VALUE.into(), Value::Null));
                self.require_trait(member, ENUM_VALUE);
            }
        }
    }

    fn link_inherited_members(&mut self, owner: usize) {
        let VertexId::Known(id) = &self.nodes[owner].id else {
            unreachable!("owners with unavailable mixins have known IDs");
        };
        let id = Rc::clone(id);
        let names = collection_member_names(self.nodes[owner].kind);
        if names.is_empty() {
            self.link_inherited_member(owner, VertexId::InheritedMember(id), "");
        } else {
            for &name in names {
                if !self.nodes[owner].edges(false).any(|(label, i)| {
                    label == "member"
                        && matches!(&self.nodes[i].id, VertexId::Known(known)
                            if known.strip_prefix(id.as_ref()).and_then(|suffix| suffix.strip_prefix('$')) == Some(name))
                }) {
                    self.link_inherited_member(owner, VertexId::Known(format!("{id}${name}").into()), name);
                }
            }
        }
    }

    fn link_inherited_member(&mut self, owner: usize, id: VertexId, name: &str) {
        let member = self.placeholder(id, target_kind(EdgeLabel::Member));
        self.link(owner, EdgeLabel::Member, member);
        self.open_trait_sources.push(member);
        let kind = self.nodes[owner].kind;
        if has_member_targets(kind) {
            let target = self.placeholder(VertexId::Anonymous, member_target_kind(kind, name));
            self.link(member, EdgeLabel::Target, target);
        } else {
            self.require_trait(member, ENUM_VALUE);
        }
    }

    fn require_trait(&mut self, index: usize, id: &'static str) {
        self.has_required_traits = true;
        self.nodes_mut()[index].required_trait = Some(id);
        let _ = self.edge(index, EdgeLabel::Trait, id);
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
        self.has_optional_errors = true;
        self.push(id, kind, None);
        dest
    }

    fn link_member(&mut self, owner: usize, index: usize, name: &str, target: Option<&'a str>) {
        self.link(owner, EdgeLabel::Member, index);
        if let Some(target) = target {
            let kind = member_target_kind(self.nodes[owner].kind, name);
            self.relationship(index, EdgeLabel::Target, target, kind);
            self.nodes_mut()[index].unresolved_member = self.nodes[index].forward.is_empty();
        }
    }

    fn connect(&mut self, source: usize, slot: usize, shape: &'a ResolvedShape) {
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
                for (position, member) in shape.members().iter().enumerate() {
                    let index = self.indexed_vertex(slot + 1 + position);
                    let target =
                        has_member_targets(shape.keyword()).then_some(member.target.as_str());
                    self.link_member(source, index, &member.name, target);
                }
            }
        }
    }
}

fn relationship_label(role: &str) -> EdgeLabel {
    match role {
        "input" => EdgeLabel::Input,
        "output" => EdgeLabel::Output,
        "errors" => EdgeLabel::Error,
        "operations" => EdgeLabel::Operation,
        "resources" => EdgeLabel::Resource,
        "identifiers" => EdgeLabel::Identifier,
        "properties" => EdgeLabel::Property,
        "collectionOperations" => EdgeLabel::CollectionOperation,
        _ => EdgeLabel::Lifecycle(Lifecycle::from_keyword(role).expect("known relationship role")),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BTreeMap, BTreeSet, BindingScopes, EXACT_HISTORIES, EdgeLabel, Evidence, Exclusions, Graph,
        Rc, Scope, ScopeRejections, VertexId,
    };
    use crate::selector::{Recovery, parser};
    use crate::{Model, ResolvedMember, ResolvedResource, ResolvedService, ResolvedShape};
    use std::collections::HashMap;

    #[test]
    fn duplicate_member_slots_keep_order_and_traversal_only_targets() {
        let member = |name: &str, target: &str| ResolvedMember {
            name: name.into(),
            target: target.into(),
        };
        let model = Model {
            shapes: BTreeMap::from([(
                "example#Structure".into(),
                ResolvedShape::Structure(vec![
                    member("repeated", "example#Missing"),
                    member("other", "smithy.api#Integer"),
                    member("repeated", "smithy.api#String"),
                ]),
            )]),
            ..Model::default()
        };
        let graph = Graph::new(&model, None);
        let owner = graph.ids["example#Structure"];
        let repeated = graph.ids["example#Structure$repeated"];
        let other = graph.ids["example#Structure$other"];
        assert_eq!(repeated, owner + 3);
        assert!(graph.nodes[owner].edges(false).eq([
            ("member", repeated),
            ("member", other),
            ("member", repeated),
        ]));
        assert!(graph.nodes[repeated].edges(true).eq([("member", owner); 2]));
        let placeholder = graph.root_count;
        assert!(
            graph.nodes[repeated]
                .edges(false)
                .eq([("", graph.ids["smithy.api#String"]), ("", placeholder),])
        );
        assert!(
            matches!(&graph.nodes[placeholder].id, VertexId::Known(id) if id.as_ref() == "example#Missing")
        );
        assert!(!graph.ids.contains_key("example#Missing"));
    }

    #[test]
    fn resource_containment_materializes_only_scopes_used_by_the_selector() {
        let size = 256;
        let resource = |i| format!("example#R{i:03}");
        let mut shapes: BTreeMap<_, _> = (0..size + 2)
            .map(|i| {
                let resources = if i < size {
                    BTreeSet::from([resource(i + 1), resource(i + 2)])
                } else {
                    BTreeSet::new()
                };
                (
                    resource(i),
                    ResolvedShape::Resource(ResolvedResource {
                        resources,
                        ..ResolvedResource::default()
                    }),
                )
            })
            .collect();
        drop(shapes.insert(
            "example#S".into(),
            ResolvedShape::Service(ResolvedService {
                operations: BTreeSet::from(["example#Missing".into()]),
                resources: BTreeSet::from([resource(0)]),
                ..ResolvedService::default()
            }),
        ));
        let model = Model {
            shapes,
            ..Model::default()
        };
        let recovery = Recovery {
            service: None,
            settled_traits: &HashMap::new(),
            unavailable_mixins: &BTreeSet::new(),
            missing_errors: &BTreeMap::new(),
            member_target_failures: &BTreeMap::new(),
            member_case_conflicts: &BTreeMap::new(),
        };
        let graph = Graph::new(&model, Some(&recovery));
        let [_, valid] = graph
            .evidence_graphs(&model)
            .expect("the missing operation needs evidence");
        let initialized = || {
            valid.scope_rejections.iter().filter(|scope| {
            matches!(scope.as_ref(), ScopeRejections::Resource { edges, .. } if edges.get().is_some())
        }).count()
        };
        let select = |source, applications: &[(&str, &str)]| {
            let steps = parser::parse(source)
                .unwrap_or_else(|offset| panic!("invalid selector at {offset}"));
            valid.targets(source, &steps, applications)
        };
        assert!(valid.resource_checks.candidates.len() >= size - 1);
        assert_eq!(initialized(), 0);
        assert_eq!(
            *select(
                "service:test(-[operation]-> operation)",
                &[("example#S", "example#mark")]
            ),
            BTreeSet::from([valid.ids["example#S"]])
        );
        assert_eq!(initialized(), 0);
        assert_eq!(
            *select("-[operation]-> operation <-[operation]- service", &[]),
            BTreeSet::from([valid.ids["example#S"]])
        );
        assert_eq!(
            initialized(),
            0,
            "unfiltered starts have no eligible resource operation edges"
        );
        assert_eq!(
            *select("> operation <-[operation]- service", &[]),
            BTreeSet::from([valid.ids["example#S"]])
        );
        assert_eq!(
            initialized(),
            0,
            "the forward wildcard's type filter rejects every resource edge"
        );
        assert_eq!(
            *select(
                "resource[id|name=R000] -[resource]-> resource[id|name=R001]",
                &[]
            ),
            BTreeSet::from([valid.ids["example#R001"]])
        );
        assert_eq!(initialized(), 1);
        assert!(select("resource[id|name=R002] <-[resource]- resource[id|name=R001] <-[resource]- resource[id|name=R000]", &[]).is_empty());
        assert_eq!(initialized(), 2);
    }

    fn service_forks(size: usize) -> Graph<'static> {
        let mut graph = Graph::default();
        graph.push(VertexId::Known("example#Read".into()), "operation", None);
        let mut scopes: BindingScopes = BTreeMap::new();
        for _ in 0..size {
            let service = graph.nodes.len();
            graph.push(VertexId::Anonymous, "service", None);
            let resource = graph.nodes.len();
            graph.push(VertexId::Anonymous, "resource", None);
            graph.link(service, EdgeLabel::Operation, 0);
            graph.link(service, EdgeLabel::Resource, resource);
            graph.link(resource, EdgeLabel::Operation, 0);
            drop(scopes.insert(
                service,
                Rc::new(BTreeSet::from([(resource, "operation", 0)])),
            ));
        }
        graph.root_count = graph.nodes.len();
        graph.install_scopes(scopes);
        graph
    }

    #[test]
    fn recursive_reverse_traversal_defers_unvisited_service_checks() {
        let size = 2048;
        let mut graph = service_forks(size);
        let selector = parser::parse(
            "operation[id|name=Read] :is(\
             :recursive(<-[operation]- resource -[operation]-> operation), \
             operation[id|name=Detached] <-[operation]- service)",
        )
        .unwrap_or_else(|offset| panic!("invalid selector at {offset}"));
        assert_eq!(graph.service_checks.candidates.len(), size);
        assert_eq!(*graph.evaluate_targets(&selector, &[]), BTreeSet::from([0]));
        assert!(!graph.activate_reverse_checks());
        assert_eq!(graph.reverse_contexts.borrow().values.len(), 1);
    }

    #[test]
    fn recursive_reverse_traversal_bounds_visited_service_histories() {
        let size = 256;
        let mut graph = service_forks(size);
        let parse = || {
            parser::parse(
                "operation[id|name=Read] :recursive(:is(\
                 <-[operation]- resource -[operation]-> operation, \
                 <-[operation]- resource <-[resource]- service)) operation",
            )
            .unwrap_or_else(|offset| panic!("invalid selector at {offset}"))
        };
        assert_eq!(*graph.evaluate_targets(&parse(), &[]), BTreeSet::from([0]));
        assert!(graph.activate_reverse_checks());
        assert_eq!(graph.service_checks.active.len(), size);
        assert_eq!(*graph.evaluate_targets(&parse(), &[]), BTreeSet::from([0]));
        assert!(graph.reverse_contexts.borrow().values.len() <= size * EXACT_HISTORIES + 1);
    }

    #[test]
    fn possible_reverse_service_overflow_does_not_prove_absence() {
        let mut graph = service_forks(EXACT_HISTORIES + 1);
        let lower = Evidence::ORDINARY;
        let upper = graph.negated_evidence(lower);
        let layout = graph.vertex_layout();
        for resource in graph.neighbors_of_kind(0, true, &["operation"], Some("resource"), upper) {
            assert!(
                graph
                    .neighbors(resource, true, &["resource"], lower)
                    .next()
                    .is_some()
            );
        }
        assert!(graph.activate_reverse_checks());
        let overflow = graph
            .neighbors_of_kind(0, true, &["operation"], Some("resource"), upper)
            .flat_map(|resource| graph.neighbors(resource, false, &["operation"], upper))
            .find(|&i| {
                let path = graph.traversal(layout.position(i).1);
                path.service_history.exclusions == Exclusions::Overflow
            })
            .expect("distinct possible prefixes exhaust the exact history budget");
        let parents =
            |mode| graph.neighbors_of_kind(overflow, true, &["operation"], Some("service"), mode);
        assert!(parents(lower).next().is_none());
        assert!(parents(upper).next().is_some());
    }

    #[test]
    fn recursive_reverse_traversal_bounds_fork_histories_before_interning() {
        let size = 64;
        let mut graph = Graph::default();
        graph.push(VertexId::Known("example#Child".into()), "resource", None);
        let mut scopes: BindingScopes = BTreeMap::new();
        for _ in 0..size {
            let parent = graph.nodes.len();
            graph.push(VertexId::Known("example#Parent".into()), "resource", None);
            let resource = graph.nodes.len();
            graph.push(VertexId::Known("example#R".into()), "resource", None);
            graph.link(parent, EdgeLabel::Resource, 0);
            graph.link(parent, EdgeLabel::Resource, resource);
            graph.link(resource, EdgeLabel::Resource, 0);
            drop(scopes.insert(parent, Rc::new(BTreeSet::from([(resource, "resource", 0)]))));
        }
        graph.root_count = graph.nodes.len();
        graph.install_scopes(scopes);
        let source = "resource[id|name=Child] :recursive(<-[resource]- resource[id|name=R] \
                      :is(-[resource]-> resource[id|name=Child], <-[resource]- resource))";
        let parse = || {
            parser::parse(source).unwrap_or_else(|offset| panic!("invalid selector at {offset}"))
        };
        assert_eq!(graph.evaluate_targets(&parse(), &[]).len(), size + 1);
        assert!(graph.activate_reverse_checks());
        assert_eq!(graph.resource_checks.active.len(), size);
        assert_eq!(*graph.evaluate_targets(&parse(), &[]), BTreeSet::from([0]));
        let contexts = graph.reverse_contexts.borrow();
        assert!(
            contexts
                .histories
                .values()
                .all(|paths| paths.iter().all(|part| part.len() < EXACT_HISTORIES))
        );
        assert!(contexts.values.len() <= graph.root_count * (EXACT_HISTORIES + 1));
        let overflow = contexts
            .values
            .iter()
            .position(|path| {
                path.scope == Scope::Unscoped
                    && path.resource_history.exclusions == Exclusions::Overflow
            })
            .unwrap_or_else(|| panic!("fixture must overflow the exact history bound"));
        drop(contexts);
        let child = graph
            .vertex_layout()
            .index(0, graph.scope_rejections.len() + 1 + overflow);
        let lower = Evidence::ORDINARY;
        let upper = graph.negated_evidence(lower);
        let reaches_parent = |mode| {
            graph
                .neighbors(child, true, &["resource"], mode)
                .any(|i| graph.origin(i) == 1)
        };
        assert!(!reaches_parent(lower));
        assert!(reaches_parent(upper));
    }
}
