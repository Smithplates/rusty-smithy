//! Validate effective trait nodes against user definitions and the private prelude graph.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::rc::Rc;
use std::sync::LazyLock;

use rusty_smithy_ast::EnumKind;
use rusty_smithy_ast::{is_valid_absolute_root_id, is_valid_identifier, timestamp};
use rusty_smithy_parser::is_valid_number;

mod equality;

use crate::{
    Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, EnumValues, MetadataValue as Value,
    Model, ResolvedMember, Traits, ValidationSources, defaults, http_response,
    metadata::{self, GapStep, NodeStep, NumberParts},
    prelude,
    shape_id::ShapeId,
};

const ENUM: &str = "smithy.api#enum";
const ID_REF: &str = "smithy.api#idRef";
const LENGTH: &str = "smithy.api#length";
const PATTERN: &str = "smithy.api#pattern";
const RANGE: &str = "smithy.api#range";
const REQUIRED: &str = "smithy.api#required";
const SPARSE: &str = "smithy.api#sparse";
const UNIQUE_ITEMS: &str = "smithy.api#uniqueItems";

pub(super) const CONSTRAINTS: [&str; 9] = [
    ENUM,
    ENUM_VALUE,
    ID_REF,
    LENGTH,
    PATTERN,
    RANGE,
    REQUIRED,
    SPARSE,
    UNIQUE_ITEMS,
];

#[derive(Clone, Copy, Default)]
pub(super) struct ConstraintStatus<'a> {
    failed: Option<&'a HashSet<String>>,
    provisional: Option<&'a HashSet<&'static str>>,
}

impl ConstraintStatus<'_> {
    pub(super) fn is_unavailable(self, id: &str) -> bool {
        self.has_failed(id) || self.provisional.is_some_and(|traits| traits.contains(id))
    }

    pub(super) fn has_failed(self, id: &str) -> bool {
        self.failed.is_some_and(|traits| traits.contains(id))
    }
}

impl ValidationSources {
    // A winning failed application or a possible later override masks fallback.
    pub(super) fn constraint_status(&self, target: &str) -> ConstraintStatus<'_> {
        ConstraintStatus {
            failed: self.incomplete_traits.get(target),
            provisional: self.provisional_constraints.get(target),
        }
    }
}

type CompiledPattern = Result<regress::Regex, regress::Error>;
type BoundsKey = (&'static str, Option<&'static str>, *const Value);
// Trait validation can re-enter with the standalone prelude model. Both
// models remain immutably borrowed for the lifetime of these indices.
type SchemaKey<'a> = (*const Model, &'a str);

#[derive(Default)]
pub(super) struct ValidationCache<'a> {
    references: crate::selector::References<'a>,
    prelude_definitions: HashMap<(&'static str, *const Value), bool>,
    patterns: HashMap<&'a str, Rc<CompiledPattern>>,
    enums: BTreeMap<&'a str, EnumValues<usize>>,
    sources: Option<&'a ValidationSources>,
    invalid_recovered: bool,
    pattern_nodes: HashMap<*const Value, Rc<CompiledPattern>>,
    legacy_enums: HashMap<*const Value, LegacyEnum<'a>>,
    bounds: HashMap<BoundsKey, Option<Bounds<'a>>>,
    schemas: HashMap<SchemaKey<'a>, Schema<'a>>,
    members: HashMap<SchemaKey<'a>, Rc<MemberIndex<'a>>>,
}

#[derive(Clone, Copy)]
struct SchemaMember<'a> {
    definition: &'a ResolvedMember,
    traits: &'a Traits,
    position: usize,
    required: bool,
    constraints: ConstraintStatus<'a>,
}

#[derive(Default)]
struct MemberIndex<'a> {
    by_name: HashMap<&'a str, SchemaMember<'a>>,
    required: Vec<SchemaMember<'a>>,
    conflicting_member: Option<&'a str>,
}

#[derive(Default)]
struct LegacyEnum<'a> {
    wires: HashSet<&'a str>,
    errors: Vec<(usize, LegacyEnumError<'a>)>,
}

enum LegacyEnumError<'a> {
    DuplicateWire(&'a str),
    DuplicateName(&'a str),
    MissingName,
}

impl LegacyEnumError<'_> {
    fn reason(&self, position: usize) -> String {
        match self {
            Self::DuplicateWire(wire) => {
                format!("$[{position}].value: duplicate wire value {wire:?}")
            }
            Self::DuplicateName(name) => format!("$[{position}].name: duplicate name {name:?}"),
            Self::MissingName => format!("$[{position}].name: missing name in a named enum"),
        }
    }
}

impl<'a> ValidationCache<'a> {
    pub(super) fn for_assembly(sources: &'a ValidationSources) -> Self {
        Self {
            sources: Some(sources),
            ..Self::default()
        }
    }

    fn compile_pattern(&mut self, node: &'a Value, pattern: &'a str) -> &CompiledPattern {
        self.pattern_nodes
            .entry(std::ptr::from_ref(node))
            .or_insert_with(|| {
                Rc::clone(self.patterns.entry(pattern).or_insert_with(|| {
                    Rc::new(regress::Regex::from_unicode(
                        pattern.encode_utf16().map(u32::from),
                        "",
                    ))
                }))
            })
    }

    fn legacy_enum(&mut self, definition: &'a Value, gaps: &GapNodes) -> Option<&LegacyEnum<'a>> {
        let Value::Array(items) = definition else {
            return None;
        };
        Some(
            self.legacy_enums
                .entry(std::ptr::from_ref(definition))
                .or_insert_with(|| {
                    let mut index = LegacyEnum::default();
                    let mut names = HashSet::new();
                    let mut unnamed = Vec::new();
                    for (position, item) in items.iter().enumerate() {
                        let Value::Object(fields) = item else {
                            continue;
                        };
                        if let Some(Value::String(wire)) = gaps.field(fields, "value")
                            && !index.wires.insert(wire)
                        {
                            index
                                .errors
                                .push((position, LegacyEnumError::DuplicateWire(wire)));
                        }
                        match gaps.field(fields, "name") {
                            Some(Value::String(name)) if !names.insert(name) => {
                                index
                                    .errors
                                    .push((position, LegacyEnumError::DuplicateName(name)));
                            }
                            None => unnamed.push(position),
                            // Field types are checked by the prelude schema.
                            Some(_) => {}
                        }
                    }
                    if !names.is_empty() {
                        index.errors.extend(
                            unnamed
                                .into_iter()
                                .map(|position| (position, LegacyEnumError::MissingName)),
                        );
                    }
                    index
                }),
        )
    }

    fn schema(&mut self, model: &'a Model, id: &str) -> Option<Schema<'a>> {
        let owner = std::ptr::from_ref(model);
        if let Some(shape) = self.schemas.get(&(owner, id)) {
            return Some(*shape);
        }
        let shape = model.schema(id)?;
        let _ = self.schemas.insert((owner, shape.id), shape);
        Some(shape)
    }

    fn member_index(&mut self, model: &'a Model, shape: &Schema<'a>) -> Rc<MemberIndex<'a>> {
        let key = (std::ptr::from_ref(model), shape.id);
        if let Some(index) = self.members.get(&key) {
            return Rc::clone(index);
        }
        let mut index = MemberIndex::default();
        index.by_name.reserve(shape.members.len());
        for (position, member) in shape.members.iter().enumerate() {
            let name = member.name.as_str();
            // Constructed models may repeat a declaration. Re-entering the same
            // child for each copy multiplies work at every recursive level.
            if let Some(first) = index.by_name.get(name) {
                if member.target != first.definition.target {
                    let _ = index.conflicting_member.get_or_insert(name);
                }
                continue;
            }
            let id = format!("{}${name}", shape.id);
            let traits = model.schema_traits(&id);
            let constraints = self.constraint_status(&id);
            let required = shape.kind == "structure"
                && !constraints.is_unavailable(REQUIRED)
                && traits
                    .get(REQUIRED)
                    .is_some_and(|node| self.is_valid_prelude_trait(REQUIRED, node));
            let entry = SchemaMember {
                definition: member,
                traits,
                position,
                required,
                constraints,
            };
            if required {
                index.required.push(entry);
            }
            let _ = index.by_name.insert(name, entry);
        }
        let index = Rc::new(index);
        drop(self.members.insert(key, Rc::clone(&index)));
        index
    }

    fn member(
        &mut self,
        model: &'a Model,
        shape: &Schema<'a>,
        name: &str,
    ) -> Option<SchemaMember<'a>> {
        self.member_index(model, shape).by_name.get(name).copied()
    }

    fn bounds(
        &mut self,
        constraint: &'static str,
        kind: Option<&'static str>,
        definition: &'a Value,
    ) -> Option<&Bounds<'a>> {
        self.bounds
            .entry((constraint, kind, std::ptr::from_ref(definition)))
            .or_insert_with(|| Bounds::read(constraint, kind, definition))
            .as_ref()
    }

    fn is_valid_prelude_trait(&mut self, id: &'static str, value: &'a Value) -> bool {
        // Leave malformed definitions and unknown field warnings to trait validation.
        static PRELUDE: Model = Model {
            introduced_bindings: BTreeMap::new(),
            mixins: BTreeMap::new(),
            inherited: BTreeMap::new(),
            overlapping_declarations: BTreeMap::new(),
            resource_elisions: BTreeSet::new(),
            inferred_enum_values: BTreeSet::new(),
            shapes: BTreeMap::new(),
            metadata: BTreeMap::new(),
            traits: BTreeMap::new(),
        };
        let key = (id, std::ptr::from_ref(value));
        if let Some(&valid) = self.prelude_definitions.get(&key) {
            return valid;
        }
        let valid = PRELUDE
            .visit_trait_value(id, id, value, &[], self, reject_invalid_trait)
            .is_ok();
        let _ = self.prelude_definitions.insert(key, valid);
        valid
    }

    fn has_incomplete_members(&self, id: &str) -> bool {
        self.sources
            .is_some_and(|sources| sources.defaults.incomplete_mixins.contains(id))
    }

    pub(super) fn constraint_status(&self, target: &str) -> ConstraintStatus<'a> {
        self.sources
            .map_or_else(ConstraintStatus::default, |sources| {
                sources.constraint_status(target)
            })
    }

    fn id_ref_error(
        &mut self,
        model: &'a Model,
        text: &str,
        config: &'a BTreeMap<String, Value>,
    ) -> Option<String> {
        let id = match absolute_id(text) {
            Ok(id) => id,
            Err(reason) => return Some(reason),
        };
        let required = config.get("failWhenMissing") == Some(&Value::Boolean(true));
        let selector = match config.get("selector") {
            Some(Value::String(text)) if text != "*" => Some(text),
            _ => None,
        };
        if !required && selector.is_none() {
            return None;
        }
        let exists = model.schema(id.root).is_some_and(|shape| {
            id.member
                .is_none_or(|name| self.member(model, &shape, name).is_some())
        });
        let reason = if exists {
            let selector = selector?;
            if self.references.check(model, selector, Some(text)) != Ok(false) {
                return None;
            }
            format!("shape ID {text} does not match selector {selector:?}")
        } else if required && !(id.member.is_some() && self.has_incomplete_members(id.root)) {
            format!("shape ID {text:?} does not exist")
        } else {
            return None;
        };
        Some(match config.get("errorMessage") {
            Some(Value::String(message)) => message.clone(),
            _ => reason,
        })
    }
}

struct Catalog {
    shapes: HashMap<String, (&'static str, Vec<ResolvedMember>)>,
    traits: HashMap<String, Traits>,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    let mut shapes = HashMap::with_capacity(prelude::SHAPES.len());
    let mut traits = HashMap::new();
    for shape in prelude::SHAPES {
        let id = format!("smithy.api#{}", shape.name);
        drop(traits.insert(id.clone(), decode(shape.traits)));
        let fields = shape
            .members
            .iter()
            .map(|member| {
                drop(traits.insert(format!("{id}${}", member.name), decode(member.traits)));
                ResolvedMember {
                    name: member.name.into(),
                    target: member.target.into(),
                }
            })
            .collect();
        drop(shapes.insert(id, (shape.kind, fields)));
    }
    Catalog { shapes, traits }
});

/// Substitute the prelude discriminator for an omitted `discriminated` argument.
#[must_use]
pub fn normalize_trait_value(id: &str, value: Value) -> Value {
    if id == "smithy.api#discriminated" && value == Value::Null {
        return CATALOG.traits[id][defaults::ID].clone();
    }
    value
}

fn decode(text: &str) -> Traits {
    fn node(json: serde_json::Value) -> Value {
        use serde_json::Value as Json;
        match json {
            Json::String(s) => Value::String(s),
            Json::Number(n) => Value::Number(n.to_string()),
            Json::Bool(b) => Value::Boolean(b),
            Json::Null => Value::Null,
            Json::Array(items) => Value::Array(items.into_iter().map(node).collect()),
            Json::Object(fields) => {
                Value::Object(fields.into_iter().map(|(k, v)| (k, node(v))).collect())
            }
        }
    }
    let fields: BTreeMap<String, serde_json::Value> =
        serde_json::from_str(text).expect("generated prelude trait object");
    fields.into_iter().map(|(k, v)| (k, node(v))).collect()
}

pub(super) fn prelude_traits(id: &str) -> Option<&'static Traits> {
    if !id.starts_with("smithy.api#") {
        return None;
    }
    CATALOG.traits.get(id)
}

#[derive(Clone, Copy)]
struct Schema<'a> {
    id: &'a str,
    kind: &'static str,
    members: &'a [ResolvedMember],
    traits: &'a Traits,
}

pub(super) fn effective_constraint<'a>(
    id: &str,
    member: Option<(&'a Traits, ConstraintStatus<'_>)>,
    (target, target_status): (&'a Traits, ConstraintStatus<'_>),
) -> Option<&'a Value> {
    if member.is_some_and(|(_, status)| status.is_unavailable(id)) {
        return None;
    }
    member.and_then(|(traits, _)| traits.get(id)).or_else(|| {
        if target_status.is_unavailable(id) {
            return None;
        }
        target.get(id)
    })
}

impl Model {
    pub(super) fn schema_traits(&self, id: &str) -> &Traits {
        static EMPTY: Traits = Traits::new();
        self.traits
            .get(id)
            .or_else(|| prelude_traits(id))
            .unwrap_or(&EMPTY)
    }

    fn schema(&self, id: &str) -> Option<Schema<'_>> {
        let (id, kind, members) = if let Some((id, shape)) = self.shapes.get_key_value(id) {
            (id, shape.keyword(), shape.members())
        } else {
            let (id, (kind, members)) = CATALOG.shapes.get_key_value(id)?;
            (id, *kind, members.as_slice())
        };
        Some(Schema {
            id,
            kind,
            members,
            traits: self.schema_traits(id),
        })
    }

    fn constraint_target_kind<'a>(
        &'a self,
        id: &str,
        cache: &mut ValidationCache<'a>,
    ) -> Option<&'static str> {
        let id = ShapeId::split(id);
        let target = match id.member {
            Some(name) => cache
                .member(self, &self.schema(id.root)?, name)?
                .definition
                .target
                .as_str(),
            None => id.root,
        };
        Some(self.schema(target)?.kind)
    }

    /// Check resolved trait applications, ignoring unknown structure field warnings.
    /// [`Self::validate_indexes`] checks protocol member index values separately.
    ///
    /// # Errors
    /// Returns the first value that violates its trait schema.
    pub fn validate_trait_values(&self) -> Result<(), Kind> {
        let mut cache = ValidationCache::default();
        for (target, traits) in &self.traits {
            for (id, value) in traits {
                self.visit_trait_value(target, id, value, &[], &mut cache, reject_invalid_trait)?;
            }
        }
        Ok(())
    }

    // Return whether an unresolved ID hides a critical schema failure.
    pub(super) fn check_trait_values<E>(
        &self,
        sources: &ValidationSources,
        enums: BTreeMap<&str, EnumValues<usize>>,
        emit: &mut Emit<'_, E>,
    ) -> Result<bool, E> {
        let applications: usize = sources
            .origins
            .values()
            .map(crate::traits::TraitMap::len)
            .sum();
        let mut ordered = Vec::with_capacity(applications + sources.evidence.len());
        let mut applicable = HashMap::new();
        for (target, traits) in &sources.origins {
            let values = self.schema_traits(target);
            for (id, origin) in traits.iter() {
                if origin.check_retained_value
                    && *applicable
                        .entry(id.as_str())
                        .or_insert_with(|| self.is_applicable_trait(id))
                    && let Some(value) = values.get(id)
                {
                    ordered.push((target, id, origin, value, &[][..]));
                }
            }
        }
        for (target, id, evidence) in &sources.evidence {
            if *applicable
                .entry(id.as_str())
                .or_insert_with(|| self.is_applicable_trait(id))
            {
                ordered.push((
                    target,
                    id,
                    &evidence.origin,
                    &evidence.node.value,
                    evidence.node.gaps.as_slice(),
                ));
            }
        }
        ordered.sort_unstable_by_key(|(_, _, origin, _, _)| origin.order);
        let mut cache = ValidationCache {
            enums,
            ..ValidationCache::for_assembly(sources)
        };
        for (target, id, origin, value, gaps) in ordered {
            self.visit_trait_value(target, id, value, gaps, &mut cache, |index, kind| {
                emit(Diagnostic {
                    kind,
                    primary: origin.location(index),
                    related: None,
                })
            })?;
        }
        Ok(cache.invalid_recovered)
    }

    fn visit_trait_value<'a, E>(
        &'a self,
        target: &str,
        id: &str,
        value: &'a Value,
        gaps: &[Vec<GapStep>],
        cache: &mut ValidationCache<'a>,
        mut report: impl FnMut(Option<usize>, Kind) -> Result<(), E>,
    ) -> Result<(), E> {
        // The protocol pass checks index values and the indexed marker's node type.
        if id == crate::indexes::IDX || !crate::indexes::is_constructible_trait(id, value) {
            return Ok(());
        }
        let mut visitor = Visitor {
            model: self,
            target,
            id,
            index: None,
            depth_issues: 0,
            report: &mut report,
            cache,
            gaps: GapNodes::new(value, gaps),
        };
        if let Some(constraint) = match id {
            LENGTH => Some(LENGTH),
            RANGE => Some(RANGE),
            _ => None,
        } {
            let kind = (constraint == RANGE)
                .then(|| self.constraint_target_kind(target, visitor.cache))
                .flatten();
            // A malformed bound does not prevent checking its usable peer.
            if let Some(bounds) = visitor.cache.bounds(constraint, kind, value)
                && let Some(reason) = &bounds.error
            {
                let reason = format!("$: {reason}");
                visitor.invalid(reason)?;
            }
        }
        if id == http_response::HTTP
            && let Value::Object(http) = value
            && let Some(Value::String(uri)) = http.get("uri")
            && !uri.is_empty()
            && let Some(reason) = http_response::uri_pattern_error(uri)
        {
            visitor.invalid(format!("$.uri: {reason}"))?;
        }
        if id == PATTERN
            && let Value::String(pattern) = value
            && let Err(error) = visitor.cache.compile_pattern(value, pattern)
        {
            let reason = format!("$: invalid pattern {pattern:?}: {error}");
            visitor.invalid_at(value, reason)?;
        }
        if id == ID_REF
            && let Value::Object(config) = value
            && let Some(node @ Value::String(selector)) = config.get("selector")
            && let Err(offset) = visitor.cache.references.check(self, selector, None)
        {
            visitor.invalid_at(
                node,
                format!("$.selector: invalid or unsupported selector at byte {offset}"),
            )?;
        }
        visitor.visit(id, value, format_args!("$"), 0, None)?;
        if id == crate::TRAIT_ID
            && let Value::Object(definition) = value
            && let Some(Value::Array(conflicts)) = definition.get("conflicts")
        {
            for (index, item) in conflicts.iter().enumerate() {
                if let Value::String(text) = item
                    && let Err(reason) = absolute_id(text)
                {
                    visitor.invalid(format!("$.conflicts[{index}]: {reason}"))?;
                }
            }
        }
        if id == ENUM
            && let Some(index) = visitor.cache.legacy_enum(value, &visitor.gaps)
        {
            for (position, error) in &index.errors {
                (visitor.report)(
                    Some(*position),
                    Kind::InvalidTraitValue {
                        target: target.into(),
                        trait_id: id.into(),
                        reason: error.reason(*position),
                    },
                )?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct GapNodes {
    // Look up placeholders by identity while visiting the assembled evidence tree.
    missing: HashSet<*const Value>,
    parents: HashSet<*const Value>,
}

impl GapNodes {
    pub(super) fn new(root: &Value, paths: &[Vec<GapStep>]) -> Self {
        let mut nodes = Self::default();
        for path in paths {
            let mut value = root;
            for step in path {
                let _ = nodes.parents.insert(std::ptr::from_ref(value));
                value = match (step, value) {
                    (GapStep::Index(i), Value::Array(items)) => &items[*i],
                    (GapStep::Field(name), Value::Object(fields)) => &fields[name.as_ref()],
                    _ => unreachable!("path in lowered node"),
                };
            }
            let _ = nodes.missing.insert(std::ptr::from_ref(value));
        }
        nodes
    }

    pub(super) fn is_missing(&self, value: &Value) -> bool {
        self.missing.contains(&std::ptr::from_ref(value))
    }

    // Direct field checks must distinguish a supplied but unresolved field from an absent one.
    fn field<'a>(&self, fields: &'a BTreeMap<String, Value>, name: &str) -> Option<&'a Value> {
        let value = fields.get(name)?;
        Some(if self.is_missing(value) {
            &Value::Null
        } else {
            value
        })
    }
}

struct Visitor<'model, 'a, E> {
    model: &'model Model,
    target: &'a str,
    id: &'a str,
    index: Option<usize>,
    depth_issues: usize,
    report: &'a mut dyn FnMut(Option<usize>, Kind) -> Result<(), E>,
    cache: &'a mut ValidationCache<'model>,
    gaps: GapNodes,
}

impl<'model, E> Visitor<'model, '_, E> {
    fn invalid_at(&mut self, value: &Value, reason: String) -> Result<(), E> {
        // Resolution already reported this ID. Only gate response checks.
        if self.gaps.is_missing(value) {
            self.cache.invalid_recovered = true;
            return Ok(());
        }
        self.invalid(reason)
    }

    fn invalid(&mut self, reason: String) -> Result<(), E> {
        (self.report)(
            self.index,
            Kind::InvalidTraitValue {
                target: self.target.into(),
                trait_id: self.id.into(),
                reason,
            },
        )
    }

    fn report_node_issue(
        &mut self,
        path: fmt::Arguments<'_>,
        issue: metadata::NodeIssue<'_>,
    ) -> Result<(), E> {
        self.depth_issues += usize::from(matches!(issue, metadata::NodeIssue::Depth));
        self.invalid(node_issue_reason(path, issue))
    }

    fn visit(
        &mut self,
        id: &str,
        value: &Value,
        path: fmt::Arguments<'_>,
        depth: usize,
        member: Option<SchemaMember<'model>>,
    ) -> Result<(), E> {
        let Some(shape) = self.cache.schema(self.model, id) else {
            return Ok(());
        };
        if shape.kind == "document" {
            return self.visit_open_node(value, path, depth);
        }
        if let Some(issue) = value.node_issue(depth) {
            return self.report_node_issue(path, issue);
        }
        let valid = match (shape.kind, value) {
            ("list", _) => matches!(value, Value::Array(_)),
            ("map" | "structure" | "union", _) => matches!(value, Value::Object(_)),
            ("enum" | "intEnum", _) => self.enum_allows(&shape, value),
            ("timestamp", Value::String(text)) => parse_timestamp(text).is_some(),
            ("bigInteger" | "bigDecimal", Value::String(text)) => {
                is_valid_number(text)
                    && (shape.kind == "bigDecimal" || !text.contains(['.', 'e', 'E']))
            }
            (kind, _) => defaults::is_scalar_value(kind, value),
        };
        if !valid {
            return self.invalid_at(
                value,
                format!("{path}: expected {} value for {id}", shape.kind),
            );
        }
        let target = (shape.traits, self.cache.constraint_status(shape.id));
        let member = member.map(|member| (member.traits, member.constraints));
        let effective = |id| effective_constraint(id, member, target);
        if let Some(reason) = constraint_error(self.model, self.cache, shape.kind, value, effective)
        {
            if depth == 0 && matches!(value, Value::Array(_)) {
                self.index = reason.first_excess_index();
            }
            self.invalid_at(value, format!("{path}: {}", reason.into_reason()))?;
        }
        match value {
            Value::Array(items) => {
                let depth_issues = self.depth_issues;
                for (i, item) in items.iter().enumerate() {
                    if depth == 0 {
                        self.index = Some(i);
                    }
                    self.collection(&shape, "member", item, format_args!("{path}[{i}]"), depth)?;
                }
                if self.depth_issues == depth_issues
                    && effective(UNIQUE_ITEMS)
                        .is_some_and(|node| self.cache.is_valid_prelude_trait(UNIQUE_ITEMS, node))
                    && let Some(index) =
                        self.model
                            .duplicate_item(self.cache, &shape, items, |item| {
                                !self.gaps.is_missing(item)
                                    && !self.gaps.parents.contains(&std::ptr::from_ref(item))
                            })
                {
                    if depth == 0 {
                        self.index = Some(index);
                    }
                    self.invalid(format!("{path}[{index}]: duplicate item"))?;
                }
            }
            Value::Object(entries) if shape.kind == "map" => {
                for (key, item) in entries {
                    let field = format_args!("{path}[{key:?}]");
                    self.collection(
                        &shape,
                        "key",
                        &Value::String(key.clone()),
                        format_args!("{field} (key)"),
                        depth,
                    )?;
                    self.collection(&shape, "value", item, field, depth)?;
                }
            }
            Value::Object(entries) => self.object(&shape, entries, path, depth)?,
            _ => {}
        }
        Ok(())
    }

    fn enum_allows(&mut self, shape: &Schema<'model>, value: &Value) -> bool {
        let kind = if shape.kind == "enum" {
            EnumKind::String
        } else {
            EnumKind::Integer
        };
        self.cache
            .enums
            .entry(shape.id)
            .or_insert_with(|| {
                let mut values = EnumValues::new(kind);
                // Prelude and directly constructed models have no assembly index.
                for (position, member) in shape.members.iter().enumerate() {
                    let id = format!("{}${}", shape.id, member.name);
                    drop(values.check(
                        &id,
                        self.model.schema_traits(&id).get(ENUM_VALUE),
                        position,
                    ));
                }
                values
            })
            .allows_value(shape.id, value)
    }

    fn visit_open_node(
        &mut self,
        value: &Value,
        path: fmt::Arguments<'_>,
        depth: usize,
    ) -> Result<(), E> {
        value.visit_node_issues(depth, &mut Vec::new(), &mut |steps, issue| {
            if depth == 0
                && let Some(NodeStep::Index(index)) = steps.first()
            {
                self.index = Some(*index);
            }
            let suffix = fmt::from_fn(|f| steps.iter().try_for_each(|step| write!(f, "{step}")));
            self.report_node_issue(format_args!("{path}{suffix}"), issue)
        })
    }

    fn collection(
        &mut self,
        shape: &Schema<'model>,
        name: &str,
        value: &Value,
        path: fmt::Arguments<'_>,
        depth: usize,
    ) -> Result<(), E> {
        if matches!(value, Value::Null) {
            return if self.gaps.is_missing(value)
                || self
                    .cache
                    .constraint_status(shape.id)
                    .is_unavailable(SPARSE)
                || shape
                    .traits
                    .get(SPARSE)
                    .is_some_and(|node| self.cache.is_valid_prelude_trait(SPARSE, node))
            {
                Ok(())
            } else {
                self.invalid(format!("{path}: null in non-sparse {}", shape.kind))
            };
        }
        if let Some(member) = self.cache.member(self.model, shape, name) {
            self.visit_member(member, value, path, depth)?;
        }
        Ok(())
    }

    fn visit_member(
        &mut self,
        member: SchemaMember<'model>,
        value: &Value,
        path: fmt::Arguments<'_>,
        depth: usize,
    ) -> Result<(), E> {
        if member.required && matches!(value, Value::Null) && !self.gaps.is_missing(value) {
            return self.invalid(format!("{path}: unexpected null"));
        }
        self.visit(
            &member.definition.target,
            value,
            path,
            depth + 1,
            Some(member),
        )
    }

    fn object(
        &mut self,
        shape: &Schema<'model>,
        entries: &BTreeMap<String, Value>,
        path: fmt::Arguments<'_>,
        depth: usize,
    ) -> Result<(), E> {
        let incomplete = self.cache.has_incomplete_members(shape.id);
        if shape.kind == "union" {
            let Some((name, value)) = entries.first_key_value().filter(|_| entries.len() == 1)
            else {
                return self.invalid(format!("{path}: union requires exactly one member"));
            };
            let path = format_args!("{path}{}", NodeStep::Field(name));
            let Some(member) = self.cache.member(self.model, shape, name) else {
                if incomplete {
                    return self.visit_open_node(value, path, depth + 1);
                }
                return self.invalid(format!("{path}: unknown union member"));
            };
            return self.visit_member(member, value, path, depth);
        }
        let index = self.cache.member_index(self.model, shape);
        if let Some(name) = index.conflicting_member {
            return self.invalid(format!("{path}: conflicting targets for member {name}"));
        }
        let mut known = Vec::new();
        let mut unknown = Vec::new();
        for (name, value) in entries {
            if let Some(member) = index.by_name.get(name.as_str()) {
                // A lone field with no missing required peers needs no ordering.
                if entries.len() == 1 && index.required.len() == usize::from(member.required) {
                    let field = format_args!("{path}{}", NodeStep::Field(name));
                    return self.visit_member(*member, value, field, depth);
                }
                known.push((member, Some(value)));
            } else {
                unknown.push((name, value));
            }
        }
        known.extend(index.required.iter().filter_map(|member| {
            (!entries.contains_key(&member.definition.name)).then_some((member, None))
        }));
        known.sort_unstable_by_key(|(member, _)| member.position);
        for (member, supplied) in known {
            let name = &member.definition.name;
            match supplied {
                None => {
                    self.invalid(format!("{path}: missing required member {name}"))?;
                }
                Some(value) => self.visit_member(
                    *member,
                    value,
                    format_args!("{path}{}", NodeStep::Field(name)),
                    depth,
                )?,
            }
        }
        for (name, value) in unknown {
            let path = format_args!("{path}{}", NodeStep::Field(name));
            self.visit_open_node(value, path, depth + 1)?;
            if incomplete {
                continue;
            }
            (self.report)(
                self.index,
                Kind::UnknownTraitField(self.target.into(), self.id.into(), path.to_string()),
            )?;
        }
        Ok(())
    }
}

fn reject_invalid_trait(_: Option<usize>, kind: Kind) -> Result<(), Kind> {
    match kind {
        Kind::UnknownTraitField(..) => Ok(()),
        _ => Err(kind),
    }
}

impl fmt::Display for NodeStep<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field(name) if is_valid_identifier(name) => write!(f, ".{name}"),
            Self::Field(name) => write!(f, "[{name:?}]"),
            Self::Index(index) => write!(f, "[{index}]"),
        }
    }
}

fn node_issue_reason(path: fmt::Arguments<'_>, issue: metadata::NodeIssue<'_>) -> String {
    match issue {
        metadata::NodeIssue::Depth => format!("{path}: excessive node nesting"),
        metadata::NodeIssue::Number(text) => format!("{path}: invalid number {text:?}"),
    }
}

fn parse_timestamp(text: &str) -> Option<(i64, u32)> {
    if !text.ends_with(['Z', 'z']) {
        return None;
    }
    timestamp::parse_rfc3339(text).filter(|&(seconds, _)| {
        (-62_135_596_800..=253_402_300_799).contains(&seconds)
            && (seconds != 253_402_300_799 || timestamp_fraction(text) <= "999")
    })
}

fn timestamp_fraction(text: &str) -> &str {
    // Keep all significant fractional digits; the parsed date only carries milliseconds.
    text.trim_end_matches(['Z', 'z'])
        .split_once('.')
        .map_or("", |(_, digits)| digits.trim_end_matches('0'))
}

fn absolute_id(text: &str) -> Result<ShapeId<'_>, String> {
    let id = ShapeId::split(text);
    if is_valid_absolute_root_id(id.root) && id.member.is_none_or(is_valid_identifier) {
        Ok(id)
    } else {
        Err(format!("expected absolute shape ID, found {text:?}"))
    }
}

pub(super) enum ConstraintError<'a> {
    InvalidBlobEncoding,
    Violation(String),
    Bound {
        constraint: &'static str,
        name: &'static str,
        limit: &'a str,
        actual: Cow<'a, str>,
    },
}

impl ConstraintError<'_> {
    // In a merged list, the first excess item has zero-based index max.
    fn first_excess_index(&self) -> Option<usize> {
        match self {
            Self::Bound {
                constraint: LENGTH,
                name: "max",
                limit,
                ..
            } => usize::try_from(limit.parse::<i64>().ok()?).ok(),
            _ => None,
        }
    }

    pub(super) fn into_reason(self) -> String {
        match self {
            Self::InvalidBlobEncoding => "invalid Base64 blob".into(),
            Self::Violation(reason) => reason,
            Self::Bound {
                constraint,
                name,
                limit,
                actual,
            } => format!("{constraint} {name} {limit}, found {actual}"),
        }
    }
}

pub(super) fn constraint_error<'a: 'value, 'value>(
    model: &'a Model,
    cache: &mut ValidationCache<'a>,
    kind: &'static str,
    value: &'value Value,
    effective: impl Fn(&'static str) -> Option<&'a Value>,
) -> Option<ConstraintError<'value>> {
    let length = match (kind, value) {
        ("blob", Value::String(text)) => match defaults::base64_len(text) {
            Some(length) => Some(length),
            None => return Some(ConstraintError::InvalidBlobEncoding),
        },
        ("string" | "enum", Value::String(text)) => {
            if let Some(definition @ Value::Object(config)) = effective(ID_REF)
                && cache.is_valid_prelude_trait(ID_REF, definition)
                && let Some(reason) = cache.id_ref_error(model, text, config)
            {
                return Some(ConstraintError::Violation(reason));
            }
            if kind == "string"
                && let Some(definition) = effective(ENUM)
                && let Some(index) = cache.legacy_enum(definition, &GapNodes::default())
                && !index.wires.contains(text.as_str())
                && cache.is_valid_prelude_trait(ENUM, definition)
            {
                return Some(ConstraintError::Violation(format!(
                    "{text:?} is not a member of {ENUM}"
                )));
            }
            if let Some(node @ Value::String(pattern)) = effective(PATTERN)
                && let Ok(regex) = cache.compile_pattern(node, pattern)
                && regex
                    .find_from_ucs2(&text.encode_utf16().collect::<Vec<_>>(), 0)
                    .next()
                    .is_none()
            {
                return Some(ConstraintError::Violation(format!(
                    "does not match pattern {pattern:?}"
                )));
            }
            effective(LENGTH).map(|_| text.chars().count())
        }
        ("list", Value::Array(items)) => Some(items.len()),
        ("map", Value::Object(entries)) => Some(entries.len()),
        _ => None,
    };
    if let Some(length) = length {
        return cache
            .bounds(LENGTH, None, effective(LENGTH)?)?
            .value_error(LENGTH, length.to_string().into());
    }
    let bounds = effective(RANGE)?;
    if !matches!(
        kind,
        "byte"
            | "short"
            | "integer"
            | "intEnum"
            | "long"
            | "float"
            | "double"
            | "bigInteger"
            | "bigDecimal"
    ) {
        return None;
    }
    cache
        .bounds(RANGE, Some(kind), bounds)?
        .value_error(RANGE, node_text(value)?.into())
}

fn node_text(value: &Value) -> Option<&str> {
    match value {
        Value::Number(text) | Value::String(text) => Some(text),
        _ => None,
    }
}

struct Bound<'a> {
    text: &'a str,
    number: NumberParts<'a>,
}

impl<'a> Bound<'a> {
    fn read(constraint: &str, value: &'a Value) -> Option<Self> {
        if constraint == LENGTH && !defaults::is_scalar_value("long", value) {
            return None;
        }
        let text = node_text(value).filter(|s| is_valid_number(s))?;
        Some(Self {
            text,
            number: NumberParts::split(text),
        })
    }

    fn fits_range_target(&self, kind: &str) -> bool {
        match kind {
            "byte" | "short" | "integer" | "long" | "bigInteger" => {
                defaults::is_integer_value(kind, self.text)
            }
            "intEnum" => defaults::is_integer_value("integer", self.text),
            "float" | "double" => {
                let max = if kind == "float" {
                    f64::from(f32::MAX)
                } else {
                    f64::MAX
                };
                // Compare before rounding the bound to the target floating-point type.
                self.number
                    .compare_magnitude(&NumberParts::split(&format!("{max:.0}")))
                    != Ordering::Greater
            }
            _ => true,
        }
    }
}

struct Bounds<'a> {
    min: Option<Bound<'a>>,
    max: Option<Bound<'a>>,
    has_malformed_limit: bool,
    error: Option<String>,
}

impl<'a> Bounds<'a> {
    fn read(constraint: &str, kind: Option<&str>, definition: &'a Value) -> Option<Self> {
        let Value::Object(bounds) = definition else {
            return None;
        };
        let [min, max] =
            ["min", "max"].map(|name| bounds.get(name).map(|value| Bound::read(constraint, value)));
        // An application can be visited before its constraint definition.
        let mut parsed = Self {
            has_malformed_limit: matches!(min, Some(None)) || matches!(max, Some(None)),
            min: min.flatten(),
            max: max.flatten(),
            error: None,
        };
        parsed.error = parsed.definition_error(constraint, kind);
        Some(parsed)
    }

    fn definition_error(&self, constraint: &str, kind: Option<&str>) -> Option<String> {
        if !self.has_malformed_limit && self.min.is_none() && self.max.is_none() {
            return Some(format!("{constraint} requires min or max"));
        }
        // The prelude diagnoses malformed nodes. Still check the usable peer.
        for (name, limit) in [("min", &self.min), ("max", &self.max)] {
            let Some(limit) = limit else { continue };
            let text = limit.text;
            if constraint == LENGTH && limit.number.compare(&NumberParts::split("0")).is_lt() {
                return Some(format!(
                    "{constraint} {name} must be nonnegative, found {text}"
                ));
            }
            if let Some(kind) = kind
                && !limit.fits_range_target(kind)
            {
                return Some(format!("{constraint} {name} {text} does not fit {kind}"));
            }
        }
        if let (Some(min), Some(max)) = (&self.min, &self.max)
            && min.number.compare(&max.number).is_gt()
        {
            return Some(format!(
                "{constraint} min {} exceeds max {}",
                min.text, max.text
            ));
        }
        None
    }

    fn value_error<'value>(
        &self,
        constraint: &'static str,
        actual: Cow<'value, str>,
    ) -> Option<ConstraintError<'value>>
    where
        'a: 'value,
    {
        if self.has_malformed_limit || self.error.is_some() {
            return None;
        }
        let mut number = None;
        for (name, invalid, limit) in [
            ("min", Ordering::Less, self.min.as_ref()),
            ("max", Ordering::Greater, self.max.as_ref()),
        ] {
            let Some(limit) = limit else { continue };
            if match actual.as_ref() {
                "NaN" => {
                    return Some(ConstraintError::Violation(format!(
                        "{constraint} requires an ordered number, found NaN"
                    )));
                }
                "Infinity" => invalid == Ordering::Greater,
                "-Infinity" => invalid == Ordering::Less,
                _ => {
                    number
                        .get_or_insert_with(|| NumberParts::split(&actual))
                        .compare(&limit.number)
                        == invalid
                }
            } {
                return Some(ConstraintError::Bound {
                    constraint,
                    name,
                    limit: limit.text,
                    actual,
                });
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{Kind, ValidationCache, Value};
    use crate::{Model, ResolvedShape, assemble};
    use rusty_smithy_ast::MAX_NODE_DEPTH;
    use rusty_smithy_parser::parse_document;

    #[test]
    fn prelude_constraint_validation_uses_its_own_member_definitions() {
        let id = "smithy.api#idRef";
        let mut model = Model::default();
        drop(
            model
                .shapes
                .insert(id.into(), ResolvedShape::Structure(Vec::new())),
        );
        let config =
            Value::Object([("failWhenMissing".into(), Value::String("yes".into()))].into());
        let mut cache = ValidationCache::default();
        let mut warnings = Vec::new();
        model
            .visit_trait_value("example#S", id, &config, &[], &mut cache, |_, kind| {
                warnings.push(kind);
                Ok::<_, std::convert::Infallible>(())
            })
            .unwrap();
        assert!(matches!(warnings.as_slice(), [Kind::UnknownTraitField(..)]));
        assert!(!cache.is_valid_prelude_trait(id, &config));
    }

    #[test]
    fn depth_findings_skip_only_containing_list_uniqueness() {
        let doc = parse_document(
            "$version: \"2.0\"\nnamespace example\n\
             structure Row { child: Row }\n\
             @uniqueItems list Rows { member: Row }\n\
             @trait structure t { deep: Rows, later: Rows }\n@t string S",
        )
        .unwrap();
        let model = assemble(&[("depth", &doc)]).unwrap();
        let leaf = Value::Object(
            [
                ("child".into(), Value::Object(BTreeMap::new())),
                ("extra".into(), Value::Array(vec![])),
            ]
            .into(),
        );
        let item = (3..MAX_NODE_DEPTH).fold(leaf, |child, _| {
            Value::Object([("child".into(), child)].into())
        });
        let empty = Value::Object(BTreeMap::new());
        let value = Value::Object(
            [
                ("deep".into(), Value::Array(vec![item.clone(), item])),
                ("later".into(), Value::Array(vec![empty.clone(), empty])),
            ]
            .into(),
        );
        let mut findings = Vec::new();
        model
            .visit_trait_value(
                "example#S",
                "example#t",
                &value,
                &[],
                &mut ValidationCache::default(),
                |_, kind| {
                    findings.push(match kind {
                        Kind::InvalidTraitValue { reason, .. } => reason,
                        Kind::UnknownTraitField(_, _, path) => format!("warning: {path}"),
                        other => panic!("{other:?}"),
                    });
                    Ok::<_, std::convert::Infallible>(())
                },
            )
            .unwrap();
        let first = format!("$.deep[0]{}", ".child".repeat(MAX_NODE_DEPTH - 3));
        let second = format!("$.deep[1]{}", ".child".repeat(MAX_NODE_DEPTH - 3));
        assert_eq!(
            findings,
            [
                format!("{first}.child: excessive node nesting"),
                format!("{first}.extra: excessive node nesting"),
                format!("warning: {first}.extra"),
                format!("{second}.child: excessive node nesting"),
                format!("{second}.extra: excessive node nesting"),
                format!("warning: {second}.extra"),
                "$.later[1]: duplicate item".into(),
            ]
        );
    }
}
