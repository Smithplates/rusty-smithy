use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::rc::Rc;

use rusty_smithy_ast::Lifecycle;

use super::{is_kind, kinds::Kind};
use crate::{
    ENUM_VALUE, EntityRef, MetadataValue as Value, Model, ResolvedShape, Traits,
    aggregate::{collection_member_names, is_map_key},
    prelude,
    shape_id::ShapeId,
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
            .and_then(|r| r.settled_traits.get(id))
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

fn target_kind(label: &str) -> TargetKind {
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
        target_kind("")
    }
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
                let target_kind = if label.is_empty() && source.is_map_key {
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
    pub(super) eligible_traits: Option<Rc<HashSet<String>>>,
    pub required_trait: Option<&'static str>,
    pub version: Option<&'a str>,
    pub unresolved_member: bool,
    pub incomplete_enum_members: bool,
    forward: Vec<(&'static str, usize)>,
    reverse: Vec<(&'static str, usize)>,
}

impl Vertex<'_> {
    pub(super) fn may_inherit(&self, id: &str) -> bool {
        self.eligible_traits
            .as_ref()
            .is_some_and(|ids| ids.contains(id))
            && self
                .settled_traits
                .is_none_or(|settled| !settled.contains(id))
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

    pub(super) fn neighbors<'a>(
        &'a self,
        reverse: bool,
        labels: &'a [&str],
    ) -> impl Iterator<Item = usize> + 'a {
        // Java's deprecated bound selector follows incoming resource
        // bindings in both directions, never ordinary operation bindings.
        let owners = (self.kind == "resource" && labels.contains(&"bound"))
            .then_some(&self.reverse)
            .into_iter()
            .flatten()
            .filter(|(label, _)| *label == "resource");
        self.edges(reverse)
            .iter()
            .filter(move |(label, _)| is_selected_label(self.kind, label, labels))
            .chain(owners)
            .map(|&(_, index)| index)
    }
}

#[derive(Clone, Default)]
pub(super) struct Graph<'a> {
    pub nodes: Vec<Vertex<'a>>,
    pub ids: BTreeMap<String, usize>,
    pub root_count: usize,
    pub has_missing_errors: bool,
    pub open_trait_sources: Vec<usize>,
    trait_definitions: Vec<usize>,
    pub string_targets: Vec<usize>,
    missing: Vec<MissingEdge<'a>>,
}

impl<'a> Graph<'a> {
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
            if shape.keyword() == "enum"
                && recovery.is_some_and(|r| r.unavailable_mixins.contains(id.as_str()))
            {
                graph.nodes[graph.ids[id]].incomplete_enum_members = true;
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
                let _ = graph.edge(index, "trait", id);
            }
            // Java exposes the synthetic key only for string enums whose
            // effective members all have string values. It has no model edge.
            let node = &graph.nodes[index];
            if node.kind == "enum" {
                let partial = recovery.filter(|_| node.incomplete_enum_members);
                if let Some(items) = node
                    .neighbors(false, &["member"])
                    .map(|i| enum_definition(&graph.nodes[i], partial))
                    .collect::<Option<Vec<_>>>()
                {
                    let mut view = traits.clone();
                    drop(view.insert(SYNTHETIC_ENUM.into(), Value::Array(items)));
                    graph.nodes[index].traits = Some(Cow::Owned(view));
                }
            }
        }
        if let Some(recovery) = recovery {
            graph.link_recovery_members(recovery.unavailable_mixins);
            for (id, settled) in recovery.settled_traits {
                if let Some(&i) = graph.ids.get(id) {
                    graph.nodes[i].settled_traits = Some(settled);
                    graph.open_trait_sources.push(i);
                }
            }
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
        graph.link_declared(recovery.map(|r| r.missing_members));
        graph.index_eligible_traits(0);
        graph
    }

    // Parse each definition once and share the allowed keys across open
    // vertices with the same owner and known member presence.
    fn index_eligible_traits(&mut self, first_source: usize) {
        let sources = &self.open_trait_sources[first_source..];
        if sources.is_empty() {
            return;
        }
        let mut groups = BTreeMap::<_, (Vec<usize>, HashSet<String>)>::new();
        for &i in sources {
            let node = &self.nodes[i];
            let owner = self.member_owner_kind(node);
            let map_key = matches!(&node.id, VertexId::Known(id)
                if owner.is_some_and(|kind| is_map_key(kind, ShapeId::split(id).member.unwrap_or_default())));
            let kind = Kind {
                name: node.kind,
                owner,
                has_members: node.neighbors(false, &["member"]).next().is_some(),
                is_map_key: map_key,
            };
            let (indices, _) = groups.entry(kind).or_default();
            indices.push(i);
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
                .and_then(|s| super::parser::parse(s).ok())
                .map(|rule| super::kinds::outputs(&rule));
            for (kind, (_, keys)) in &mut groups {
                if outputs.as_ref().is_none_or(|kinds| kind.can_match(kinds)) {
                    let _ = keys.insert(id.clone());
                }
            }
        }
        for (indices, keys) in groups.into_values() {
            let keys = Rc::new(keys);
            for i in indices {
                self.nodes[i].eligible_traits = Some(Rc::clone(&keys));
            }
        }
    }

    pub(super) fn member_owner_kind(&self, member: &Vertex<'_>) -> Option<&'static str> {
        member
            .neighbors(true, &["member"])
            .next()
            .map(|i| self.nodes[i].kind)
    }

    fn is_trait_definition(&self, index: usize) -> bool {
        // Definitions are collected in vertex order.
        self.trait_definitions.binary_search(&index).is_ok()
    }

    // Probe only the opposite endpoint set, without materializing every
    // potential application as an edge in the ordinary graph.
    pub(super) fn possible_traits(
        &self,
        index: usize,
        reverse: bool,
    ) -> impl Iterator<Item = usize> + '_ {
        let candidates: &[usize] = if reverse && self.is_trait_definition(index) {
            &self.open_trait_sources
        } else if !reverse && self.nodes[index].eligible_traits.is_some() {
            &self.trait_definitions
        } else {
            &[]
        };
        candidates.iter().copied().filter(move |&other| {
            let (source, definition) = if reverse {
                (other, index)
            } else {
                (index, other)
            };
            matches!(&self.nodes[definition].id, VertexId::Known(id)
                if !self.nodes[source].requires_trait(id) && self.nodes[source].may_inherit(id))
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
            incomplete_enum_members: false,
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
    fn link_declared(&mut self, missing_members: Option<&'a BTreeMap<String, String>>) {
        let mut edges = std::mem::take(&mut self.missing);
        let mut data_requirements = BTreeMap::new();
        for edge in &mut edges {
            if edge.target.is_empty()
                && let VertexId::Known(member) = &self.nodes[edge.owner].id
                && let Some(target) = missing_members.and_then(|map| map.get(member))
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
                if requires_members(self.nodes[dest].kind) {
                    self.link_inherited_members(dest, target);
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
        for id in unavailable {
            let Some(&owner) = self.ids.get(*id) else {
                continue;
            };
            let kind = self.nodes[owner].kind;
            let inherited: &[&str] = match kind {
                "structure" => &["member"],
                _ if requires_members(kind)
                    && self.nodes[owner]
                        .neighbors(false, &["member"])
                        .any(|i| matches!(self.nodes[i].id, VertexId::Known(_))) =>
                {
                    &["member"]
                }
                "service" => &["operation", "resource", "error"],
                "operation" => &["error"],
                _ => &[],
            };
            for &label in inherited {
                if label == "member" {
                    graph.link_inherited_members(owner, id);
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
                    && self.nodes[owner]
                        .neighbors(false, &["member"])
                        .next()
                        .is_none())
            {
                self.link_inherited_members(owner, id);
            }
        }
    }

    fn retain_enum_value_keys(&mut self, owner: usize) {
        let members: Vec<_> = self.nodes[owner].neighbors(false, &["member"]).collect();
        for member in members {
            let node = &mut self.nodes[member];
            let Some(traits) = node.traits.as_mut() else {
                continue;
            };
            if traits.contains_key(ENUM_VALUE) {
                node.required_trait = Some(ENUM_VALUE);
            } else {
                // The wire may be unsettled, but every enum member has the key.
                drop(traits.to_mut().insert(ENUM_VALUE.into(), Value::Null));
                self.require_trait(member, ENUM_VALUE);
            }
        }
    }

    fn link_inherited_members(&mut self, owner: usize, id: &str) {
        let names = collection_member_names(self.nodes[owner].kind);
        if names.is_empty() {
            let identity = VertexId::InheritedMember(id.into());
            self.link_inherited_member(owner, identity, "");
        } else {
            for &name in names {
                let id = format!("{id}${name}");
                if !self.nodes[owner]
                    .neighbors(false, &["member"])
                    .any(|i| matches!(&self.nodes[i].id, VertexId::Known(known) if *known == id))
                {
                    self.link_inherited_member(owner, VertexId::Known(id), name);
                }
            }
        }
    }

    fn link_inherited_member(&mut self, owner: usize, id: VertexId, name: &str) {
        let member = self.placeholder(id, target_kind("member"));
        self.link(owner, "member", member);
        self.open_trait_sources.push(member);
        let kind = self.nodes[owner].kind;
        if has_member_targets(kind) {
            let target = self.placeholder(VertexId::Anonymous, member_target_kind(kind, name));
            self.link(member, "", target);
        } else {
            self.require_trait(member, ENUM_VALUE);
        }
    }

    fn require_trait(&mut self, index: usize, id: &'static str) {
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
            let kind = member_target_kind(self.nodes[owner].kind, name);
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
                let label = match edge.role {
                    "errors" => "error",
                    "operations" => "operation",
                    "resources" => "resource",
                    "identifiers" => "identifier",
                    "properties" => "property",
                    "collectionOperations" => "collectionOperation",
                    lifecycle => lifecycle,
                };
                self.relationship(source, label, edge.target, target_kind(label));
            }
            return;
        }
        match shape {
            ResolvedShape::Operation(op) => {
                for (role, target) in op.relationships().filter(|&(_, id)| id != crate::UNIT) {
                    let label = if role == "errors" { "error" } else { role };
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
