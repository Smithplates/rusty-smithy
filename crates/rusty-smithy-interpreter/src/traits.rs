use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};
use std::convert::Infallible;

use rusty_smithy_ast::{
    Document, EnumKind, Node, NodeKind, Shape, ShapeKind, SpannedText, StatementKind, Target, Trait,
};
use rusty_smithy_parser::is_valid_number;

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, FileState,
    MetadataValue as Value, Scope, SourceRange, TRAIT_ID, Traits, ValidationSources, defaults,
    enums,
    indexes::IDX,
    metadata::{self, GapStep, IdContext, LoweredNode},
    mixins::{LocalMixins, MIXIN, Parents},
    operation, prelude,
    schema::{CONSTRAINTS, GapNodes},
    shape_id,
};

pub(super) type MixinLocations = BTreeMap<String, (usize, SourceRange)>;
pub(super) type EarlyRoots<'a> = HashMap<&'a str, EarlyTraits>;

#[derive(Default)]
pub(super) struct EarlyTraits {
    local: HashSet<String>,
}

impl EarlyTraits {
    fn includes(&self, id: &str) -> bool {
        id == MIXIN || operation::is_relationship_trait(id) || self.local.contains(id)
    }
}

pub(super) fn can_define_trait(kind: &str) -> bool {
    !matches!(kind, "operation" | "service" | "resource")
}

fn forbidden_trait_definition_kind(target: &str, declarations: &Declarations<'_>) -> Option<Kind> {
    let shape_kind = declarations.get(target)?.shape.kind.keyword();
    match shape_kind {
        "operation" => Some(Kind::InvalidOperationTraitDefinition(target.into())),
        _ if !can_define_trait(shape_kind) => Some(Kind::InvalidEntityTraitDefinition {
            shape_kind,
            id: target.into(),
        }),
        _ => None,
    }
}

type ApplicationValues = BTreeMap<String, BTreeMap<String, (Value, Origin)>>;

#[derive(Default)]
pub(super) struct Applications {
    values: ApplicationValues,
    enum_groups: HashMap<usize, BTreeMap<String, (Value, Origin)>>,
    arrays: HashMap<String, HashMap<String, ArrayEvidence>>,
    incomplete: HashMap<String, HashMap<String, PartialEvidence>>,
    mixin_locations: MixinLocations,
}

pub(super) type Origins = BTreeMap<String, BTreeMap<String, Origin>>;

pub(super) struct TraitEvidence {
    pub node: LoweredNode,
    pub origin: Origin,
}

impl TraitEvidence {
    fn rejected(value: Value, location: SourceRange, file_index: usize) -> Self {
        Self {
            node: LoweredNode {
                value,
                gaps: Vec::new(),
                malformed: false,
            },
            origin: Origin::new(location, file_index, false),
        }
    }
}

#[derive(Default)]
struct PartialEvidence {
    applications: Vec<TraitEvidence>,
    settled: Settled,
}

// A gap contributes nothing. Remember the first witness at each known path,
// including container shape, so each new application needs just one traversal.
#[derive(Default)]
struct Settled(Option<(Witness, Observation)>);

#[derive(Clone, Copy)]
enum Witness {
    Retained,
    Partial(usize),
}

enum Observation {
    Object(Vec<(String, Settled)>),
    Array(Vec<Settled>),
    Scalar(Value),
}

impl Settled {
    fn observe(&mut self, value: &Value, gaps: &GapNodes, source: Witness) -> Option<Witness> {
        if gaps.is_missing(value) {
            return None;
        }
        let (first, known) = self.0.get_or_insert_with(|| {
            let observation = match value {
                Value::Object(fields) => Observation::Object(
                    fields
                        .keys()
                        .map(|k| (k.clone(), Self::default()))
                        .collect(),
                ),
                Value::Array(items) => {
                    Observation::Array(items.iter().map(|_| Self::default()).collect())
                }
                _ => Observation::Scalar(value.clone()),
            };
            (source, observation)
        });
        let mut conflict = None;
        match (known, value) {
            (Observation::Object(keys), Value::Object(fields)) if keys.len() == fields.len() => {
                for ((key, child), (name, item)) in keys.iter_mut().zip(fields) {
                    if key != name {
                        return Some(*first);
                    }
                    conflict = conflict.or(child.observe(item, gaps, source));
                }
            }
            (Observation::Array(children), Value::Array(items))
                if children.len() == items.len() =>
            {
                for (child, item) in children.iter_mut().zip(items) {
                    conflict = conflict.or(child.observe(item, gaps, source));
                }
            }
            (Observation::Scalar(previous), _) if metadata::are_equal(previous, value) => {}
            _ => return Some(*first),
        }
        conflict
    }
}

struct ArrayEvidence {
    length: usize,
    origin: Origin,
    // Contributions absent from the retained value, including rejected arrays.
    supplemental: Vec<(usize, LoweredNode)>,
}

impl ArrayEvidence {
    fn finish(self, complete: Option<&Value>) -> Option<TraitEvidence> {
        if self.supplemental.is_empty() {
            return None;
        }
        let mut complete = match complete {
            Some(Value::Array(items)) => items.clone().into_iter(),
            _ => Vec::new().into_iter(),
        };
        let mut items = Vec::with_capacity(self.length);
        let mut gaps = Vec::new();
        for (start, node) in self.supplemental {
            items.extend(complete.by_ref().take(start - items.len()));
            let Value::Array(children) = node.value else {
                unreachable!("array contribution");
            };
            items.extend(children);
            gaps.extend(node.gaps.into_iter().map(|mut path| {
                if let Some(GapStep::Index(index)) = path.first_mut() {
                    *index += start;
                }
                path
            }));
        }
        items.extend(complete);
        Some(TraitEvidence {
            node: LoweredNode {
                value: Value::Array(items),
                gaps,
                malformed: false,
            },
            origin: self.origin,
        })
    }
}

#[derive(Clone)]
pub(super) struct Origin {
    pub first: SourceRange,
    pub order: (usize, usize),
    pub is_synthetic: bool,
    pub is_inherited: bool,
    // Inherited values and values covered by combined evidence keep their sites.
    pub check_retained_value: bool,
    // Starting element of each subsequent array application.
    appended: Vec<(usize, SourceRange)>,
}

impl Origin {
    fn conflict(&self, target: &str, id: &str, location: &SourceRange) -> Diagnostic {
        Diagnostic {
            kind: Kind::TraitConflict {
                target: target.into(),
                trait_id: id.into(),
            },
            primary: location.clone(),
            related: Some(self.first.clone()),
        }
    }

    fn new(first: SourceRange, file_index: usize, is_synthetic: bool) -> Self {
        let order = (file_index, first.span.start);
        Self {
            first,
            order,
            is_synthetic,
            is_inherited: false,
            check_retained_value: true,
            appended: Vec::new(),
        }
    }

    pub(super) fn inherited(&self) -> Self {
        Self {
            first: self.first.clone(),
            order: self.order,
            is_inherited: true,
            check_retained_value: false,
            is_synthetic: self.is_synthetic,
            appended: Vec::new(),
        }
    }

    fn merge(
        &mut self,
        previous: &mut Value,
        value: Value,
        location: &SourceRange,
        kind: &str,
    ) -> Result<(), Value> {
        let start = match (&*previous, &value) {
            (Value::Array(items), Value::Array(new))
                if matches!(kind, "list" | "set") && !new.is_empty() =>
            {
                Some(items.len())
            }
            _ => None,
        };
        previous.merge(value, matches!(kind, "list" | "set"))?;
        if let Some(start) = start {
            self.appended.push((start, location.clone()));
        }
        Ok(())
    }

    pub(super) fn location(&self, index: Option<usize>) -> &SourceRange {
        let end = self
            .appended
            .partition_point(|(start, _)| Some(*start) <= index);
        end.checked_sub(1)
            .and_then(|i| self.appended.get(i))
            .map_or(&self.first, |(_, location)| location)
    }
}

pub(super) struct Application {
    pub(super) target: String,
    pub(super) id: String,
    value: ApplicationValue,
    pub(super) is_apply: bool,
    location: SourceRange,
    kind: &'static str,
    is_user_trait_reference: bool,
}

enum ApplicationValue {
    Complete(Value),
    Partial(LoweredNode),
    Failed,
}

impl ApplicationValue {
    fn known_root(&self) -> Option<&Value> {
        match self {
            Self::Complete(value) => Some(value),
            Self::Partial(node) => node.known_root(),
            Self::Failed => None,
        }
    }
}

struct File<'a> {
    source: &'a str,
    scope: Scope<'a>,
    declarations: &'a Declarations<'a>,
    selection: Option<(&'a EarlyTraits, bool)>,
}

impl Application {
    fn record_default(&self, file: usize, defaults: &mut defaults::Sources) {
        if self.id == defaults::ID {
            defaults.record_local(
                file,
                &self.target,
                self.value.known_root(),
                matches!(self.value, ApplicationValue::Complete(_)),
                &self.location,
            );
        }
    }
}

#[derive(Default)]
struct Candidates<'a> {
    annotations: Vec<(&'a [Trait], Scope<'a>)>,
    effective: RefCell<BTreeMap<String, Option<operation::TraitValue>>>,
}

impl<'a> Candidates<'a> {
    fn matching(
        &self,
        id: &str,
        declarations: &Declarations<'_>,
    ) -> impl Iterator<Item = (&'a Trait, Scope<'a>)> {
        let short = id.strip_prefix("smithy.api#").unwrap_or(id);
        self.annotations.iter().flat_map(move |&(traits, scope)| {
            traits.iter().filter_map(move |annotation| {
                let name = annotation.id.value.as_str();
                if name != id && name != short {
                    return None;
                }
                let (resolved, exists, _) = shape_id::resolve(name, scope, declarations);
                (exists && resolved == id).then_some((annotation, scope))
            })
        })
    }
}

#[derive(Default)]
pub(super) struct Relationships<'a> {
    candidates: BTreeMap<String, Candidates<'a>>,
}

impl<'a> Relationships<'a> {
    pub(super) fn index(
        files: &[(&str, &'a Document)],
        file_state: &'a [FileState<'_>],
        declarations: &Declarations<'_>,
    ) -> Self {
        let mut relationships = Self::default();
        for (file_index, (&file, state)) in files.iter().zip(file_state).enumerate() {
            relationships.index_file(file_index, file, state.scope(), declarations);
        }
        relationships
    }

    fn index_file(
        &mut self,
        file_index: usize,
        file: (&str, &'a Document),
        scope: Scope<'a>,
        declarations: &Declarations<'_>,
    ) {
        visit_roots(
            file_index,
            file,
            scope,
            (declarations, None),
            |traits| !traits.is_empty(),
            |root| {
                let Ok(root) = root else { return };
                if shape_id::is_member_id(&root.id) {
                    return;
                }
                self.candidates
                    .entry(root.id)
                    .or_default()
                    .annotations
                    .push((root.traits, scope));
            },
        );
    }

    pub(super) fn early_roots<'b>(
        &'b self,
        parents: &Parents<'b>,
        declarations: &Declarations<'_>,
    ) -> EarlyRoots<'b> {
        let mut roots: EarlyRoots<'_> = parents
            .keys()
            .map(|&id| (id, EarlyTraits::default()))
            .collect();
        for (id, traits) in &self.candidates {
            // Any application may supply the first resolvable marker.
            for (marker, scope) in traits.matching(MIXIN, declarations) {
                let needed = &mut roots.entry(id).or_default().local;
                collect_local_traits(marker, scope, declarations, needed);
            }
        }
        roots
    }

    pub(super) fn invalidate(&self) {
        for candidate in self.candidates.values() {
            candidate.effective.borrow_mut().clear();
        }
    }

    pub(super) fn value(
        &self,
        target: &str,
        id: &str,
        declarations: &Declarations<'_>,
    ) -> Option<operation::TraitValue> {
        if declarations.get(target).and_then(|decl| decl.io_marker) == Some(id) {
            return Some(operation::TraitValue::Object);
        }
        let candidates = self.candidates.get(target)?;
        if id == TRAIT_ID && forbidden_trait_definition_kind(target, declarations).is_some() {
            return None;
        }
        if let Some(value) = candidates.effective.borrow().get(id) {
            return *value;
        }
        // These prelude traits retain the first resolvable value. Lowering and
        // conflict diagnostics belong to the ordinary, source-ordered pass.
        let value = candidates
            .matching(id, declarations)
            .find_map(|(annotation, scope)| {
                let node = annotation.value.as_ref();
                if node.is_some_and(|node| {
                    !metadata::can_lower_trait_node(
                        node,
                        scope,
                        declarations,
                        IdContext::for_trait(id),
                        0,
                    )
                }) {
                    return None;
                }
                Some(operation::TraitValue::of_node(id, node))
            });
        let _ = candidates.effective.borrow_mut().insert(id.into(), value);
        value
    }
}

fn collect_local_traits(
    marker: &Trait,
    scope: Scope<'_>,
    declarations: &Declarations<'_>,
    needed: &mut HashSet<String>,
) {
    let Some(NodeKind::Object(entries)) = marker.value.as_ref().map(|node| &node.kind) else {
        return;
    };
    for (key, value) in entries {
        if key.value == "localTraits"
            && let NodeKind::Array(ids) = &value.kind
        {
            needed.extend(ids.iter().filter_map(|node| match &node.kind {
                NodeKind::ShapeId(id) => Some(shape_id::resolve(id, scope, declarations).0),
                NodeKind::String(id) => Some(id.clone()),
                _ => None,
            }));
        }
    }
}

fn index_trait(index: &SpannedText) -> Option<Trait> {
    if !matches!(index.value.as_bytes().first(), Some(b'1'..=b'9'))
        || index.value.parse::<i32>().is_err()
    {
        return None;
    }
    Some(Trait {
        id: SpannedText {
            value: IDX.into(),
            span: index.span.clone(),
        },
        value: Some(Node {
            kind: NodeKind::Number(index.value.clone()),
            span: index.span.clone(),
        }),
        span: index.span.clone(),
    })
}

// Check placement even if the root is unknown. Numeric equality can discard
// the original spelling, so check known wires before merging.
fn check_before_merge(
    id: &str,
    target: &str,
    value: Option<&Value>,
    (declarations, file): (&Declarations<'_>, usize),
) -> Option<Kind> {
    match id {
        IDX if matches!(value, Some(Value::Number(text)) if !is_valid_number(text)) => {
            Some(Kind::IndexRange(target.into()))
        }
        defaults::ID => defaults::check_number(target, value?),
        ENUM_VALUE => {
            let member_shape = target
                .split_once('$')
                .and_then(|(root, _)| declarations.get(root))
                .map(|declaration| &declaration.shape_for(Some(file)).kind);
            match member_shape {
                Some(ShapeKind::Enum { kind, .. }) => {
                    enums::wire_key(*kind, target, Some(value?)).err()
                }
                _ => Some(Kind::InvalidEnumValueTarget(target.into())),
            }
        }
        _ => None,
    }
}

fn enum_wire_group(
    application: &Application,
    file: usize,
    (declarations, local_mixins): (&Declarations<'_>, Option<&LocalMixins<'_>>),
) -> (bool, Option<usize>) {
    if application.id != ENUM_VALUE {
        return (false, None);
    }
    let Some((root, _)) = application.target.split_once('$') else {
        return (false, None);
    };
    let Some(declaration) = declarations.get(root) else {
        return (false, None);
    };
    let occurrence = declaration.in_file(file);
    let group = local_mixins.and_then(|mixins| {
        mixins
            .enum_group(root, file)
            .filter(|&group| Some(group) != mixins.enum_group(root, declaration.file_index))
    });
    let different_kind =
        occurrence.is_some_and(|shape| shape.kind.keyword() != declaration.shape.kind.keyword());
    (different_kind || group.is_some(), group)
}

impl Applications {
    fn incomplete_evidence(&mut self, target: String, id: String) -> &mut PartialEvidence {
        self.incomplete
            .entry(target)
            .or_default()
            .entry(id)
            .or_default()
    }

    fn partial_conflict(&mut self, application: &Application) -> Option<&Origin> {
        let Application {
            target,
            id,
            value,
            kind,
            ..
        } = application;
        let retained = self.values.get(target).and_then(|ids| ids.get(id));
        // Appendable arrays agree regardless of their contents. Their root
        // kind is still known even when every contribution has gaps.
        if matches!(*kind, "list" | "set")
            && retained.is_none()
            && let Some(array) = self.arrays.get(target).and_then(|ids| ids.get(id))
            && !matches!(value.known_root()?, Value::Array(_))
        {
            return Some(&array.origin);
        }
        let (evidence, witness) = match value {
            ApplicationValue::Partial(node) if !node.malformed => {
                if matches!(*kind, "list" | "set") && matches!(node.value, Value::Array(_)) {
                    if let Some((previous, origin)) = retained {
                        return (!matches!(previous, Value::Array(_))).then_some(origin);
                    }
                    let evidence = self.incomplete.get(target)?.get(id)?;
                    let (Witness::Partial(index), _) = evidence.settled.0.as_ref()? else {
                        return None;
                    };
                    return Some(&evidence.applications[*index].origin);
                }
                let evidence = self
                    .incomplete
                    .entry(target.clone())
                    .or_default()
                    .entry(id.clone())
                    .or_default();
                if evidence.settled.0.is_none()
                    && let Some((previous, _)) = retained
                {
                    let _ =
                        evidence
                            .settled
                            .observe(previous, &GapNodes::default(), Witness::Retained);
                }
                let witness = evidence.settled.observe(
                    &node.value,
                    &GapNodes::new(&node.value, &node.gaps),
                    Witness::Partial(evidence.applications.len()),
                )?;
                (evidence, witness)
            }
            ApplicationValue::Complete(value) if retained.is_none() => {
                let evidence = self.incomplete.get_mut(target)?.get_mut(id)?;
                let witness = std::mem::take(&mut evidence.settled).observe(
                    value,
                    &GapNodes::default(),
                    Witness::Retained,
                )?;
                (evidence, witness)
            }
            _ => return None,
        };
        match witness {
            Witness::Retained => Some(&retained?.1),
            Witness::Partial(index) => Some(&evidence.applications[index].origin),
        }
    }

    fn record_evidence(
        &mut self,
        application: &mut Application,
        file_index: usize,
        sources: &mut ValidationSources,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        if let Some(previous) = self.partial_conflict(application) {
            diagnostics.push(previous.conflict(
                &application.target,
                &application.id,
                &application.location,
            ));
        }
        let Application {
            target,
            id,
            value,
            location,
            kind,
            ..
        } = application;
        if id == MIXIN
            && shape_id::is_member_id(target)
            && let Entry::Vacant(entry) = self.mixin_locations.entry(target.clone())
        {
            let _ = entry.insert((file_index, location.clone()));
            diagnostics.push(Diagnostic {
                kind: crate::mixins::member_marker_error(target),
                primary: location.clone(),
                related: None,
            });
        }
        let partial = match std::mem::replace(value, ApplicationValue::Failed) {
            ApplicationValue::Partial(node) => Some(node),
            other => {
                *value = other;
                None
            }
        };
        if let Some(root) = partial.as_ref().and_then(LoweredNode::known_root)
            && let Some(kind) = sources.check_discarded_index(id, target, root, location)
        {
            diagnostics.push(Diagnostic {
                kind,
                primary: location.clone(),
                related: None,
            });
        }
        let items = match (&*value, &partial) {
            (ApplicationValue::Complete(Value::Array(items)), _)
            | (
                _,
                Some(LoweredNode {
                    value: Value::Array(items),
                    ..
                }),
            ) if matches!(*kind, "list" | "set") => Some(items),
            _ => None,
        };
        if let Some(items) = items {
            let len = items.len();
            let array = self
                .arrays
                .entry(target.clone())
                .or_default()
                .entry(id.clone())
                .or_insert_with(|| ArrayEvidence {
                    length: 0,
                    origin: Origin::new(location.clone(), file_index, false),
                    supplemental: Vec::new(),
                });
            if len != 0 {
                array.origin.appended.push((array.length, location.clone()));
            }
            if let Some(mut node) = partial {
                if node.malformed {
                    node.value = Value::Array(vec![Value::Null; len]);
                    node.gaps = (0..len).map(|i| vec![GapStep::Index(i)]).collect();
                }
                array.supplemental.push((array.length, node));
            }
            array.length += len;
        } else if let Some(node) = partial {
            let evidence = self.incomplete_evidence(target.clone(), id.clone());
            if !node.malformed {
                evidence.applications.push(TraitEvidence {
                    node,
                    origin: Origin::new(location.clone(), file_index, false),
                });
            }
        }
    }

    pub(super) fn seed_io_markers(
        &mut self,
        declarations: &Declarations<'_>,
        early: &EarlyRoots<'_>,
        remaining: &mut Self,
    ) {
        // Seed before any explicit merge so marker conflicts point to the explicit application.
        for (id, declaration) in declarations {
            if let Some(marker) = declaration.io_marker {
                let values = if early
                    .get(id.as_str())
                    .is_some_and(|traits| traits.includes(marker))
                {
                    &mut self.values
                } else {
                    &mut remaining.values
                };
                drop(values.entry(id.clone()).or_default().insert(
                    marker.into(),
                    (
                        Value::Object(BTreeMap::new()),
                        Origin::new(declaration.name_range(), declaration.file_index, true),
                    ),
                ));
            }
        }
    }

    pub(super) fn collect(
        file_index: usize,
        (source, document): (&str, &Document),
        scope: Scope<'_>,
        (declarations, local_mixins): (&Declarations<'_>, Option<&LocalMixins<'_>>),
        (early, preparing): (&EarlyRoots<'_>, bool),
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Vec<Application> {
        let file = File {
            source,
            scope,
            declarations,
            selection: None,
        };
        let mut applications = Vec::new();
        visit_roots(
            file_index,
            (source, document),
            scope,
            (declarations, local_mixins),
            |_| true,
            |root| match root {
                Ok(RootApplication { id, shape, traits }) => {
                    let selection = early.get(id.as_str());
                    if !preparing || selection.is_some() {
                        let start = applications.len();
                        File {
                            selection: selection.map(|traits| (traits, preparing)),
                            ..file
                        }
                        .attach(
                            &id,
                            shape.and_then(|s| s.annotations.documentation.as_ref()),
                            traits,
                            None,
                            &mut applications,
                            diagnostics,
                        );
                        if shape.is_none() {
                            for application in &mut applications[start..] {
                                application.is_apply = true;
                            }
                        }
                    }
                    if !preparing && let Some(shape) = shape {
                        file.attach_members(&id, shape, &mut applications, diagnostics);
                    }
                }
                Err(diagnostic) => {
                    if !preparing {
                        diagnostics.push(diagnostic);
                    }
                }
            },
        );
        applications
    }

    fn record_rejected(
        &mut self,
        target: String,
        id: String,
        evidence: TraitEvidence,
        sources: &mut ValidationSources,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        if let Some(kind) = sources.check_discarded_index(
            &id,
            &target,
            &evidence.node.value,
            &evidence.origin.first,
        ) {
            diagnostics.push(Diagnostic {
                kind,
                primary: evidence.origin.first,
                related: None,
            });
        } else if let Value::Array(items) = &evidence.node.value
            && let Some(array) = self
                .arrays
                .get_mut(&target)
                .and_then(|ids| ids.get_mut(&id))
        {
            // record_evidence already counted this contribution.
            array
                .supplemental
                .push((array.length - items.len(), evidence.node));
        } else {
            sources.evidence.push((target, id, evidence));
        }
    }

    pub(super) fn merge(
        &mut self,
        file_index: usize,
        applications: impl IntoIterator<Item = Application>,
        mut is_trait: impl FnMut(&str) -> bool,
        (declarations, local_mixins): (&Declarations<'_>, Option<&LocalMixins<'_>>),
        sources: &mut ValidationSources,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        for mut application in applications {
            if application.is_user_trait_reference && !is_trait(&application.id) {
                continue;
            }
            let (local_only_wire, enum_group) =
                enum_wire_group(&application, file_index, (declarations, local_mixins));
            if let Some(mixins) = local_mixins {
                if let Some(group) = enum_group {
                    self.merge_group_wire(
                        &application,
                        (group, mixins.enum_kind(group), file_index),
                        sources,
                        diagnostics,
                    );
                    continue;
                }
                if self.merge_shared_enum_wire(
                    &application,
                    file_index,
                    (declarations, mixins),
                    sources,
                    diagnostics,
                ) {
                    continue;
                }
            }
            if self.reject_invalid_application(
                &application,
                (declarations, file_index),
                local_only_wire,
                sources,
                diagnostics,
            ) || local_only_wire
            {
                continue;
            }
            self.record_evidence(&mut application, file_index, sources, diagnostics);
            application.record_default(file_index, &mut sources.defaults);
            let Application {
                target,
                id,
                value,
                location,
                kind,
                ..
            } = application;
            let ApplicationValue::Complete(value) = value else {
                if id == MIXIN {
                    sources.dispute_exports(&target, None);
                    let _ = self
                        .mixin_locations
                        .entry(target)
                        .or_insert((file_index, location));
                } else if !CONSTRAINTS.contains(&id.as_str()) {
                    sources.record_failure(&id, target);
                }
                continue;
            };
            let value = crate::normalize_trait_value(&id, value);
            match self.values.entry(target.clone()).or_default().entry(id) {
                Entry::Vacant(entry) => {
                    if entry.key() == MIXIN && !shape_id::is_member_id(&target) {
                        drop(
                            self.mixin_locations
                                .insert(target, (file_index, location.clone())),
                        );
                    }
                    let _ = entry.insert((value, Origin::new(location, file_index, false)));
                }
                Entry::Occupied(mut entry) => {
                    let (previous, origin) = entry.get_mut();
                    if origin.is_synthetic && *previous == value {
                        *origin = Origin::new(location, file_index, false);
                    } else if let Err(value) = origin.merge(previous, value, &location, kind) {
                        if entry.key() == MIXIN {
                            sources.dispute_exports(&target, Some((&entry.get().0, &value)));
                        }
                        let conflict = entry.get().1.conflict(&target, entry.key(), &location);
                        if entry.key() != ENUM_VALUE
                            || sources.defaults.enum_wires.remember_finding(&conflict)
                        {
                            diagnostics.push(conflict);
                        }
                        sources.dispute_trait(entry.key(), target.clone());
                        let id = entry.key().clone();
                        self.record_rejected(
                            target,
                            id,
                            TraitEvidence::rejected(value, location, file_index),
                            sources,
                            diagnostics,
                        );
                    }
                }
            }
        }
    }

    fn merge_shared_enum_wire(
        &mut self,
        application: &Application,
        file: usize,
        (declarations, mixins): (&Declarations<'_>, &LocalMixins<'_>),
        sources: &mut ValidationSources,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> bool {
        if !application.is_apply || application.id != ENUM_VALUE {
            return false;
        }
        let Some((root, member)) = application.target.split_once('$') else {
            return false;
        };
        let Some(declaration) = declarations.get(root) else {
            return false;
        };
        if declaration.in_file(file).is_some() {
            return false;
        }
        let groups = mixins.enum_member_groups(root, member);
        if groups.is_empty() {
            return false;
        }
        let canonical = mixins.enum_group(root, declaration.file_index);
        for &group in groups {
            if Some(group) != canonical {
                self.merge_group_wire(
                    application,
                    (group, mixins.enum_kind(group), file),
                    sources,
                    diagnostics,
                );
            }
        }
        // If the canonical shape lacks the member, the application belongs
        // only to the other groups.
        canonical.is_none_or(|group| groups.binary_search(&group).is_err())
    }

    fn merge_group_wire(
        &mut self,
        application: &Application,
        (group, kind, file): (usize, EnumKind, usize),
        sources: &mut ValidationSources,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let wires = &mut sources.defaults.enum_wires;
        let target = &application.target;
        let location = &application.location;
        if let Some(value) = application.value.known_root()
            && let Err(kind) = enums::wire_key(kind, target, Some(value))
        {
            let diagnostic = Diagnostic {
                kind,
                primary: location.clone(),
                related: None,
            };
            if wires.remember_finding(&diagnostic) {
                diagnostics.push(diagnostic);
            }
            wires.note_unavailable(group, target);
            return;
        }
        let ApplicationValue::Complete(value) = &application.value else {
            wires.note_unavailable(group, target);
            return;
        };
        match self
            .enum_groups
            .entry(group)
            .or_default()
            .entry(target.clone())
        {
            Entry::Vacant(entry) => {
                let _ = entry.insert((value.clone(), Origin::new(location.clone(), file, false)));
            }
            Entry::Occupied(mut entry) => {
                let (retained, origin) = entry.get_mut();
                if origin
                    .merge(retained, value.clone(), location, application.kind)
                    .is_err()
                {
                    let diagnostic = origin.conflict(target, ENUM_VALUE, location);
                    if wires.remember_finding(&diagnostic) {
                        diagnostics.push(diagnostic);
                    }
                    wires.dispute(group, target.clone());
                }
            }
        }
    }

    fn reject_invalid_application(
        &mut self,
        application: &Application,
        scope: (&Declarations<'_>, usize),
        local_only_wire: bool,
        sources: &mut ValidationSources,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> bool {
        let kind = check_before_merge(
            &application.id,
            &application.target,
            application.value.known_root(),
            scope,
        );
        let invalid = kind.is_some();
        if let Some(kind) = kind {
            let diagnostic = Diagnostic {
                kind,
                primary: application.location.clone(),
                related: None,
            };
            if application.id != ENUM_VALUE
                || sources.defaults.enum_wires.remember_finding(&diagnostic)
            {
                diagnostics.push(diagnostic);
            }
        }
        let complete = matches!(application.value, ApplicationValue::Complete(_));
        if local_only_wire {
            return invalid || !complete;
        }
        // Partial containers still contribute settled paths. A rejected
        // complete wire cannot settle them or displace a valid assignment.
        if !invalid || !complete {
            return false;
        }
        if application.id == ENUM_VALUE {
            let _ = self.incomplete_evidence(application.target.clone(), application.id.clone());
        } else {
            sources.record_failure(&application.id, application.target.clone());
        }
        true
    }

    pub(super) fn finish(
        self,
        sources: &mut ValidationSources,
    ) -> (BTreeMap<String, Traits>, MixinLocations) {
        for (group, values) in self.enum_groups {
            for (target, (value, origin)) in values {
                sources
                    .defaults
                    .enum_wires
                    .finish_group_wire(group, target, value, origin);
            }
        }
        for (target, ids) in self.incomplete {
            for (id, evidence) in ids {
                if (id != ENUM_VALUE && CONSTRAINTS.contains(&id.as_str()))
                    || !self
                        .values
                        .get(&target)
                        .is_some_and(|values| values.contains_key(&id))
                {
                    let _ = sources
                        .incomplete_traits
                        .entry(target.clone())
                        .or_default()
                        .insert(id.clone());
                }
                for node in evidence.applications {
                    sources.evidence.push((target.clone(), id.clone(), node));
                }
            }
        }
        let ValidationSources {
            defaults,
            enum_values,
            origins,
            ..
        } = sources;
        let traits: BTreeMap<String, Traits> = self
            .values
            .into_iter()
            .filter(|(_, values)| !values.is_empty())
            .map(|(target, values)| {
                for (id, spans) in [
                    (defaults::ID, &mut defaults.locations),
                    (ENUM_VALUE, &mut *enum_values),
                ] {
                    if let Some((_, location)) = values.get(id) {
                        drop(spans.insert(target.clone(), location.first.clone()));
                    }
                }
                let tracked = origins.entry(target.clone()).or_default();
                let values = values
                    .into_iter()
                    .map(|(id, (value, origin))| {
                        drop(tracked.insert(id.clone(), origin));
                        (id, value)
                    })
                    .collect();
                (target, values)
            })
            .collect();
        defaults
            .unresolved
            .retain(|id| !defaults.locations.contains_key(id));
        for (target, arrays) in self.arrays {
            for (id, array) in arrays {
                let retained = traits.get(&target).and_then(|ids| ids.get(&id));
                if let Some(evidence) = array.finish(retained) {
                    // The combined evidence already covers the retained array.
                    if matches!(retained, Some(Value::Array(_)))
                        && let Some(origin) =
                            origins.get_mut(&target).and_then(|ids| ids.get_mut(&id))
                    {
                        origin.check_retained_value = false;
                    }
                    let _ = sources
                        .incomplete_traits
                        .entry(target.clone())
                        .or_default()
                        .insert(id.clone());
                    sources.evidence.push((target.clone(), id, evidence));
                }
            }
        }
        (traits, self.mixin_locations)
    }
}

impl File<'_> {
    fn includes(&self, id: &str) -> bool {
        self.selection
            .is_none_or(|(traits, preparing)| traits.includes(id) == preparing)
    }

    fn attach_members(
        &self,
        id: &str,
        shape: &Shape,
        applications: &mut Vec<Application>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let is_enum = matches!(shape.kind, ShapeKind::Enum { .. });
        let is_structure = matches!(shape.kind, ShapeKind::Structure { .. });
        let unique_members = is_enum || is_structure;
        let mut names = HashSet::new();
        for member in shape.kind.members() {
            let mut index = member.index.as_ref();
            let member_id = || format!("{id}${}", member.name.value);
            if is_enum && let Some(digits) = index.take() {
                diagnostics.push(Diagnostic {
                    kind: Kind::UnexpectedEnumIndex(member_id()),
                    primary: SourceRange::new(self.source, &digits.span),
                    related: None,
                });
            }
            if !is_structure && let Some(default) = &member.default {
                diagnostics.push(Diagnostic {
                    kind: Kind::InvalidDefaultTarget(member_id()),
                    primary: SourceRange::new(self.source, &default.span),
                    related: None,
                });
            }
            if !is_enum && let Target::EnumValue(value) = &member.target {
                let span = value.as_ref().map_or(&member.name.span, |node| &node.span);
                diagnostics.push(Diagnostic {
                    kind: Kind::UnexpectedEnumValue(member_id()),
                    primary: SourceRange::new(self.source, span),
                    related: None,
                });
            }
            if unique_members && !names.insert(member.name.value.as_str()) {
                continue;
            }
            if member.annotations.first_span().is_some() || index.is_some() {
                self.attach(
                    &member_id(),
                    member.annotations.documentation.as_ref(),
                    &member.annotations.traits,
                    index,
                    applications,
                    diagnostics,
                );
            }
            let assignment = match &member.target {
                Target::EnumValue(Some(node)) if is_enum => Some((ENUM_VALUE, node)),
                Target::EnumValue(_) => None,
                _ if is_structure => member.default.as_ref().map(|node| (defaults::ID, node)),
                _ => None,
            };
            if let Some((id, node)) = assignment {
                self.attach_assignment(&member_id(), id, node, applications, diagnostics);
            }
        }
    }

    fn trait_value(
        &self,
        node: Option<&Node>,
        id: &str,
        kind: &str,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> ApplicationValue {
        let Some(node) = node else {
            return ApplicationValue::Complete(match kind {
                "structure" | "map" => Value::Object(BTreeMap::new()),
                "list" => Value::Array(Vec::new()),
                _ => Value::Null,
            });
        };
        let Ok(value) = metadata::lower_node(
            self.source,
            node,
            self.scope,
            self.declarations,
            IdContext::for_trait(id),
            &mut |d| {
                diagnostics.push(d);
                Ok::<_, Infallible>(())
            },
        );
        if value.gaps.is_empty() && !value.malformed {
            ApplicationValue::Complete(value.value)
        } else {
            ApplicationValue::Partial(value)
        }
    }

    fn attach(
        &self,
        target: &str,
        documentation: Option<&SpannedText>,
        traits: &[Trait],
        index: Option<&SpannedText>,
        applications: &mut Vec<Application>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let Self {
            source,
            scope,
            declarations,
            ..
        } = *self;
        if let Some(doc) = documentation
            && self.includes("smithy.api#documentation")
        {
            applications.push(Application {
                target: target.to_owned(),
                id: "smithy.api#documentation".into(),
                value: ApplicationValue::Complete(Value::String(doc.value.clone())),
                is_apply: false,
                location: SourceRange::new(source, &doc.span),
                kind: "string",
                is_user_trait_reference: false,
            });
        }
        let shorthand = index.and_then(index_trait);
        for annotation in traits.iter().chain(&shorthand) {
            let (id, exists, import) = shape_id::resolve(&annotation.id.value, scope, declarations);
            if !self.includes(&id) {
                continue;
            }
            let related = import.map(|target| SourceRange::new(source, &target.span));
            let (kind, is_user_trait_reference) = if let Some(declaration) = declarations.get(&id) {
                // `apply` can provide `@trait` in any file. Verify after all applications.
                diagnostics.push(Diagnostic {
                    kind: Kind::NotATrait(id.clone()),
                    primary: SourceRange::new(source, &annotation.id.span),
                    related: related.or_else(|| Some(declaration.name_range())),
                });
                (declaration.shape.kind.keyword(), true)
            } else if let Some(shape) =
                prelude::lookup(&id).filter(|shape| exists && shape.is_trait)
            {
                (shape.kind, false)
            } else {
                let kind = if exists {
                    Kind::NotATrait(id)
                } else {
                    Kind::UnknownTrait(id)
                };
                diagnostics.push(Diagnostic {
                    kind,
                    primary: SourceRange::new(source, &annotation.id.span),
                    related,
                });
                continue;
            };
            if id == TRAIT_ID
                && let Some(kind) = forbidden_trait_definition_kind(target, declarations)
            {
                diagnostics.push(Diagnostic {
                    kind,
                    primary: SourceRange::new(source, &annotation.span),
                    related: None,
                });
                continue;
            }
            let value = self.trait_value(annotation.value.as_ref(), &id, kind, diagnostics);
            applications.push(Application {
                is_apply: false,
                target: target.to_owned(),
                id,
                value,
                location: SourceRange::new(source, &annotation.span),
                kind,
                is_user_trait_reference,
            });
        }
        if let (Some(index), None) = (index, shorthand) {
            let location = SourceRange::new(source, &index.span);
            diagnostics.push(Diagnostic {
                kind: Kind::InvalidMemberIndex,
                primary: location.clone(),
                related: None,
            });
            // Keep the failure subject to the same override filtering as a valid index.
            applications.push(Application {
                target: target.to_owned(),
                id: IDX.into(),
                value: ApplicationValue::Failed,
                is_apply: false,
                location,
                kind: "integer",
                is_user_trait_reference: false,
            });
        }
    }

    fn attach_assignment(
        &self,
        target: &str,
        id: &str,
        node: &Node,
        applications: &mut Vec<Application>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let kind = "document";
        let value = self.trait_value(Some(node), id, kind, diagnostics);
        applications.push(Application {
            is_apply: false,
            target: target.to_owned(),
            id: id.into(),
            value,
            location: SourceRange::new(self.source, &node.span),
            kind,
            is_user_trait_reference: false,
        });
    }
}

struct RootApplication<'a> {
    id: String,
    shape: Option<&'a Shape>,
    traits: &'a [Trait],
}

fn visit_roots<'a>(
    file_index: usize,
    (source, document): (&str, &'a Document),
    scope: Scope<'_>,
    (declarations, local_mixins): (&Declarations<'_>, Option<&LocalMixins<'_>>),
    visits: impl Fn(&[Trait]) -> bool,
    mut visit: impl FnMut(Result<RootApplication<'a>, Diagnostic>),
) {
    let namespace = crate::namespace(document);
    for statement in &document.statements {
        match &statement.kind {
            StatementKind::Shape(shape) => {
                for (shape, _) in operation::definitions(shape) {
                    let traits = &shape.annotations.traits;
                    if visits(traits) {
                        let id = format!("{namespace}#{}", shape.name.value);
                        if crate::is_indexed_declaration(declarations.get(&id), file_index, shape) {
                            visit(Ok(RootApplication {
                                id,
                                shape: Some(shape),
                                traits,
                            }));
                        }
                    }
                }
            }
            StatementKind::Apply { target, traits, .. } if visits(traits) => {
                let (id, exists, import) = shape_id::resolve(&target.value, scope, declarations);
                let exists = local_mixins
                    .and_then(|mixins| local_apply_target(&id, file_index, declarations, mixins))
                    .unwrap_or(exists);
                let kind = if !exists {
                    if let Some(mixins) = local_mixins
                        && visit_external_defaults(
                            &id,
                            traits,
                            (file_index, scope),
                            (declarations, mixins),
                            &mut visit,
                        )
                    {
                        continue;
                    }
                    Kind::UnknownApplyTarget(id)
                } else if prelude::lookup(id.split('$').next().unwrap_or_default()).is_some() {
                    Kind::ImmutablePrelude(id)
                } else {
                    visit(Ok(RootApplication {
                        id,
                        shape: None,
                        traits,
                    }));
                    continue;
                };
                visit(Err(Diagnostic {
                    kind,
                    primary: SourceRange::new(source, &target.span),
                    related: import.map(|target| SourceRange::new(source, &target.span)),
                }));
            }
            _ => {}
        }
    }
}

// Only defaults use alternate occurrences outside the canonical member set.
fn visit_external_defaults<'a>(
    id: &str,
    traits: &'a [Trait],
    (file, scope): (usize, Scope<'_>),
    (declarations, mixins): (&Declarations<'_>, &LocalMixins<'_>),
    visit: &mut impl FnMut(Result<RootApplication<'a>, Diagnostic>),
) -> bool {
    let Some((root, _)) = id.split_once('$') else {
        return false;
    };
    let Some(declaration) = declarations.get(root) else {
        return false;
    };
    let occurrences = &mixins.occurrences;
    let reachable = match occurrences.external_default_owner(id, file, declaration.file_index) {
        crate::mixins::DefaultSelection::Anchored(owner)
        | crate::mixins::DefaultSelection::Unique(owner) => {
            occurrences.has_member_in_file(id, owner) == Some(true)
        }
        crate::mixins::DefaultSelection::Ambiguous => true,
        crate::mixins::DefaultSelection::Missing => false,
    };
    if declaration.in_file(file).is_some() || !reachable {
        return false;
    }
    let mut all_defaults = !traits.is_empty();
    for annotation in traits {
        if shape_id::resolve(&annotation.id.value, scope, declarations).0 == defaults::ID {
            visit(Ok(RootApplication {
                id: id.into(),
                shape: None,
                traits: std::slice::from_ref(annotation),
            }));
        } else {
            all_defaults = false;
        }
    }
    all_defaults
}

fn local_apply_target(
    id: &str,
    file: usize,
    declarations: &Declarations<'_>,
    mixins: &LocalMixins<'_>,
) -> Option<bool> {
    let (root, member) = id.split_once('$')?;
    let declaration = declarations.get(root)?;
    if declaration.in_file(file).is_none() && !mixins.enum_member_groups(root, member).is_empty() {
        return Some(true);
    }
    mixins.occurrences.has_member_in_file(id, file)
}
