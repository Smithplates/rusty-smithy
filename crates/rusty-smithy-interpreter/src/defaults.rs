use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use rusty_smithy_ast::timestamp;
use rusty_smithy_parser::is_valid_number;

use crate::{
    CheckedEnums, Declaration, Declarations, Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit,
    EnumValues, MetadataValue as Value, Model, ResolvedShape, SourceRange, ValidationSources,
    aggregate::{
        Aggregate, Origin, TargetKinds, is_invalid_structure_default_kind, member_spellings,
    },
    enums::LocalWires,
    metadata, mixins, prelude, schema,
    shape_id::{ShapeId, set_member_id},
    traits,
};
use mixins::{DefaultGroup, DefaultSelection};

pub(super) const ID: &str = "smithy.api#default";

enum DefaultFinding<'a> {
    Error(Kind),
    Warning(schema::ConstraintError<'a>),
}

impl DefaultFinding<'_> {
    fn into_kind(self, id: &str) -> Kind {
        match self {
            Self::Error(kind) => kind,
            Self::Warning(schema::ConstraintError::InvalidBlobEncoding) => {
                Kind::InvalidBlobEncoding(id.to_owned())
            }
            Self::Warning(error) => Kind::ZeroDefaultOutOfRange(id.to_owned(), error.into_reason()),
        }
    }
}
pub(super) type Checks<'a, 'id> = (&'a Sources, &'a BTreeMap<&'id str, EnumValues<usize>>);

#[derive(Default)]
pub(super) struct Sources {
    pub(super) locations: BTreeMap<String, traits::Site>,
    pub(super) unresolved: HashSet<String>,
    pub(super) incomplete_mixins: HashSet<String>,
    local: Option<HashMap<String, LocalApplications>>,
    pub(super) enum_wires: LocalWires,
    pub(super) occurrences: Rc<mixins::Occurrences>,
    checked_defaults: RefCell<HashSet<String>>,
    inherited: HashMap<String, HashMap<(usize, DefaultGroup), InheritedDefault>>,
}

#[derive(Clone)]
enum InheritedDefault {
    Absent,
    Unavailable,
    Known(Value),
}

type DeclarationSite<'a, 'd> = (usize, &'a Declaration<'d>);

struct LocalDefault {
    value: Option<Value>,
    complete: bool,
    location: traits::Site,
    checked: Cell<bool>,
}

#[derive(Default)]
struct LocalApplications {
    files: BTreeMap<usize, Vec<LocalDefault>>,
    by_owner: HashMap<usize, Vec<usize>>,
    shared: HashMap<DefaultGroup, Option<(usize, usize)>>,
    ambiguous: HashSet<usize>,
    ambiguous_groups: HashMap<DefaultGroup, Vec<usize>>,
}

enum GroupApplication<'a> {
    Absent,
    Unavailable,
    Known(&'a LocalDefault),
}

impl Sources {
    pub(super) fn track_locals(&mut self) {
        let _ = self.local.get_or_insert_with(HashMap::new);
    }

    pub(super) fn attach_occurrences(&mut self, occurrences: Rc<mixins::Occurrences>) {
        self.occurrences = occurrences;
    }

    pub(super) fn settle_application_owners(&mut self, declarations: &Declarations<'_>) {
        let Some(local) = &mut self.local else {
            return;
        };
        for (id, applications) in local {
            let root = id.split_once('$').map_or(id.as_str(), |(root, _)| root);
            let Some(declaration) = declarations.get(root) else {
                continue;
            };
            for (&file, values) in &applications.files {
                let owner = if declaration.in_file(file).is_some() {
                    DefaultSelection::Anchored(file)
                } else {
                    self.occurrences
                        .external_default_owner(id, file, declaration.file_index)
                };
                match owner {
                    DefaultSelection::Anchored(owner) | DefaultSelection::Unique(owner) => {
                        applications.by_owner.entry(owner).or_default().push(file);
                        if let Some(group) =
                            self.occurrences.application_default_group(id, owner, file)
                        {
                            let direct = applications.shared.entry(group).or_default();
                            if direct.is_none() {
                                *direct = values
                                    .iter()
                                    .position(|local| local.complete)
                                    .map(|index| (file, index));
                            }
                        }
                    }
                    DefaultSelection::Ambiguous => {
                        let _ = applications.ambiguous.insert(file);
                        for group in self.occurrences.possible_default_groups(id, file) {
                            let files = applications.ambiguous_groups.entry(group).or_default();
                            if files.last() != Some(&file) {
                                files.push(file);
                            }
                        }
                    }
                    DefaultSelection::Missing => {}
                }
            }
        }
    }

    pub(super) fn record_local(
        &mut self,
        file: usize,
        id: &str,
        value: Option<&Value>,
        complete: bool,
        location: &traits::Site,
    ) {
        if let Some(local) = &mut self.local {
            local
                .entry(id.into())
                .or_default()
                .files
                .entry(file)
                .or_default()
                .push(LocalDefault {
                    value: value.cloned(),
                    complete,
                    location: location.clone(),
                    checked: Cell::new(false),
                });
        }
    }

    fn applications<'a>(
        &'a self,
        id: &str,
        file: usize,
    ) -> impl Iterator<Item = (usize, &'a LocalDefault)> {
        self.locals(id).into_iter().flat_map(move |applications| {
            applications
                .by_owner
                .get(&file)
                .into_iter()
                .flatten()
                .flat_map(|&file| {
                    applications.files[&file]
                        .iter()
                        .map(move |local| (file, local))
                })
        })
    }

    fn group_application(
        &self,
        id: &str,
        occurrence: usize,
        target_file: Option<usize>,
    ) -> GroupApplication<'_> {
        let Some(applications) = self.locals(id) else {
            return GroupApplication::Absent;
        };
        let group = self.occurrences.default_group(id, occurrence, target_file);
        let anchored = group
            .as_ref()
            .and_then(|group| applications.shared.get(group));
        let unanchored = self
            .occurrences
            .unanchored_default_group(id, occurrence)
            .and_then(|group| applications.shared.get(&group));
        if anchored.is_none() && unanchored.is_none() {
            return GroupApplication::Absent;
        }
        if group.is_none() {
            return GroupApplication::Unavailable;
        }
        anchored
            .into_iter()
            .chain(unanchored)
            .filter_map(|entry| *entry)
            .min()
            .map_or(GroupApplication::Unavailable, |(file, index)| {
                GroupApplication::Known(&applications.files[&file][index])
            })
    }

    fn locals(&self, id: &str) -> Option<&LocalApplications> {
        self.local.as_ref()?.get(id)
    }

    fn ambiguous_applications(
        &self,
        id: &str,
        owner: usize,
        target_file: Option<usize>,
    ) -> Option<impl Iterator<Item = &LocalDefault>> {
        let applications = self.locals(id)?;
        let anchored = self
            .occurrences
            .default_group(id, owner, target_file)
            .and_then(|group| applications.ambiguous_groups.get(&group));
        let unanchored = self
            .occurrences
            .unanchored_default_group(id, owner)
            .and_then(|group| applications.ambiguous_groups.get(&group));
        (anchored.is_some() || unanchored.is_some()).then(|| {
            anchored
                .into_iter()
                .chain(unanchored)
                .flatten()
                .flat_map(|file| &applications.files[file])
        })
    }

    fn inherited_at(
        &self,
        id: &str,
        file: usize,
        target_file: Option<usize>,
    ) -> Option<&InheritedDefault> {
        self.occurrences
            .default_group(id, file, target_file)
            .and_then(|group| self.inherited.get(id)?.get(&(file, group)))
            .or_else(|| {
                self.ambiguous_applications(id, file, target_file)
                    .map(|_| &InheritedDefault::Unavailable)
            })
    }

    pub(super) fn inherit_occurrence_default(
        &mut self,
        id: &str,
        (owner, target_file): (usize, Option<usize>),
        (parents, incomplete): (&[(String, usize)], bool),
    ) {
        if self.local.is_none() {
            return;
        }
        let Some(group) = self.occurrences.default_group(id, owner, target_file) else {
            return;
        };
        let mut inherited = if incomplete
            || matches!(
                self.group_application(id, owner, target_file),
                GroupApplication::Unavailable
            ) {
            InheritedDefault::Unavailable
        } else {
            parents
                .iter()
                .rev()
                .find_map(|(parent, file)| {
                    let Some(file) = self.occurrences.default_parent_file(parent, owner, *file)
                    else {
                        return Some(InheritedDefault::Unavailable);
                    };
                    match self.group_application(parent, file, target_file) {
                        GroupApplication::Known(local) => {
                            return local.value.clone().map(InheritedDefault::Known);
                        }
                        GroupApplication::Unavailable => {
                            return Some(InheritedDefault::Unavailable);
                        }
                        GroupApplication::Absent => {}
                    }
                    match self.inherited_at(parent, file, target_file) {
                        None | Some(InheritedDefault::Absent) => None,
                        Some(inherited) => Some(inherited.clone()),
                    }
                })
                .unwrap_or(InheritedDefault::Absent)
        };
        // An unresolved application only matters to its eligible groups. An
        // inherited value still holds if every possible application repeats it.
        if let Some(mut applications) = self.ambiguous_applications(id, owner, target_file)
            && !matches!(&inherited, InheritedDefault::Known(value) if applications.all(|local| {
                local.complete && local.value.as_ref().is_some_and(|other| metadata::are_equal(value, other))
            }))
        {
            inherited = InheritedDefault::Unavailable;
        }
        drop(
            self.inherited
                .entry(id.into())
                .or_default()
                .insert((owner, group), inherited),
        );
    }

    pub(super) fn was_checked(&self, id: &str, origin: &traits::Origin) -> bool {
        self.locals(id).is_some_and(|applications| {
            let file = origin.order.0;
            applications.ambiguous.contains(&file)
                || applications.files.get(&file).is_some_and(|values| {
                    values
                        .iter()
                        .any(|local| local.location == origin.first && local.checked.get())
                })
        })
    }

    fn wires_at(&self, target: &str, file: usize) -> Option<&EnumValues<usize>> {
        self.enum_wires
            .checked
            .get(target)?
            .get(&file)
            .map(Rc::as_ref)
    }

    fn application_wires(
        &self,
        id: &str,
        target: &str,
        origins: Option<&traits::Origins>,
    ) -> Option<&EnumValues<usize>> {
        self.wires_at(target, origins?.get(id)?.get(ID)?.order.0)
    }

    pub(super) fn has_unproven_relationships(
        &self,
        id: &str,
        omitted_dependencies: Option<&std::collections::BTreeSet<String>>,
    ) -> bool {
        omitted_dependencies.is_some_and(|ids| ids.contains(id))
            && self.incomplete_mixins.contains(id)
    }

    fn is_merged_default_known(&self, id: &str) -> bool {
        self.locals(id)
            .is_none_or(|applications| applications.ambiguous.is_empty())
            && (self.locations.contains_key(id) || !self.unresolved.contains(id))
    }

    fn is_inheritance_known(&self, root: &str, id: &str) -> bool {
        // A successful local application takes precedence over provisional inheritance.
        self.locations.contains_key(id)
            || (!self.incomplete_mixins.contains(root) && !self.unresolved.contains(id))
    }

    fn is_effective_default_known(&self, id: &str, cache: &schema::ValidationCache<'_>) -> bool {
        self.is_merged_default_known(id) && !cache.constraint_status(id).is_unavailable(ID)
    }

    fn can_check_value(&self, id: &str, cache: &schema::ValidationCache<'_>) -> bool {
        self.is_merged_default_known(id)
            && (self.locations.contains_key(id) || !cache.constraint_status(id).is_unavailable(ID))
    }
}

pub(super) fn check_number(id: &str, value: &Value) -> Option<Kind> {
    if let Value::Number(text) = value
        && !is_valid_number(text)
    {
        return Some(Kind::InvalidDefaultValue(id.to_owned()));
    }
    None
}

fn discarded_defaults(
    sources: &ValidationSources,
) -> HashMap<&str, Vec<(&str, &traits::TraitEvidence)>> {
    let mut discarded = HashMap::new();
    for (id, key, evidence) in &sources.evidence {
        if key == ID && !sources.defaults.was_checked(id, &evidence.origin) {
            discarded
                .entry(ShapeId::split(id).root)
                .or_insert_with(Vec::new)
                .push((id.as_str(), evidence));
        }
    }
    discarded
}

impl Model {
    /// Check enum wire values, defaults and inheritance after [`Self::validate_aggregates`].
    ///
    /// # Errors
    /// Returns the first enum wire value error, or the first forbidden, incompatible or missing default.
    pub fn validate_defaults(&self) -> Result<(), Kind> {
        self.validate_enum_values()?.validate_defaults()
    }

    // Return whether a rejected target or value hid a critical default error.
    pub(super) fn check_defaults<E>(
        &self,
        ordered: &[(&str, Aggregate<'_>)],
        sources: &ValidationSources,
        enum_values: &BTreeMap<&str, EnumValues<usize>>,
        emit: &mut Emit<'_, E>,
    ) -> Result<bool, E> {
        let mut invalid_default = false;
        let defaults = &sources.defaults;
        let default_value = self.default_lookup();
        let mut cache = schema::ValidationCache::for_assembly(sources);
        let mut discarded = discarded_defaults(sources);
        for (source, aggregate) in ordered {
            let Some((root, Origin::Named(origin))) = &aggregate.definition else {
                continue;
            };
            if let Some(mut values) = discarded.remove(root.as_str()) {
                let shape = &self.shapes[root];
                let members: HashMap<_, _> = shape
                    .members()
                    .iter()
                    .map(|member| (member.name.as_str(), member.target.as_str()))
                    .collect();
                values.sort_unstable_by_key(|(_, evidence)| evidence.origin.order);
                for (id, evidence) in values {
                    let member = if let Some(name) = ShapeId::split(id).member {
                        let Some(&target) = members.get(name) else {
                            continue;
                        };
                        Some(target)
                    } else {
                        None
                    };
                    let finding =
                        if self.forbids_aggregate_default(shape, mixins::namespace(root), member) {
                            Some(DefaultFinding::Error(Kind::InvalidDefaultTarget(id.into())))
                        } else {
                            let target = match member {
                                Some("") => sources.restricted_member_target(id).unwrap_or(""),
                                _ => member.unwrap_or(root),
                            };
                            let wires = defaults.wires_at(target, evidence.origin.order.0);
                            self.default_finding(
                                id,
                                target,
                                &evidence.node.value,
                                (enum_values, wires),
                                &mut cache,
                            )
                        };
                    if let Some(finding) = finding {
                        // A forbidden default target is invalid regardless of the value.
                        if !matches!(
                            finding,
                            DefaultFinding::Error(Kind::InvalidDefaultTarget(_))
                        ) && (member == Some("") || evidence.node.known_root().is_none())
                        {
                            invalid_default |= matches!(finding, DefaultFinding::Error(_));
                            continue;
                        }
                        emit(Diagnostic {
                            kind: finding.into_kind(id),
                            primary: evidence.origin.first.to_range(),
                            related: None,
                        })?;
                    }
                }
            }
            self.visit_defaults(
                root,
                defaults,
                (enum_values, &default_value),
                &mut cache,
                Some(sources),
                |index, id, finding| {
                    let member = index.map(|i| &self.shapes[root].members()[i]);
                    // The resolution diagnostic owns a rejected member.
                    if member.is_some_and(|m| m.target.is_empty()) {
                        invalid_default |= matches!(finding, DefaultFinding::Error(_));
                        return Ok(());
                    }
                    let kind = finding.into_kind(id);
                    let primary = defaults.locations.get(id).map_or_else(
                        || {
                            let span = origin.member_name_span(&self.shapes[root], index);
                            SourceRange::new(source, span)
                        },
                        traits::Site::to_range,
                    );
                    let related = if matches!(kind, Kind::DefaultMismatch(_)) {
                        member
                            .and_then(|m| defaults.locations.get(&m.target))
                            .map(traits::Site::to_range)
                    } else {
                        None
                    };
                    emit(Diagnostic {
                        kind,
                        primary,
                        related,
                    })
                },
            )?;
        }
        Ok(invalid_default)
    }

    fn visit_defaults<'a, E, T>(
        &'a self,
        root: &str,
        sources: &Sources,
        (enum_values, default_value): (
            &BTreeMap<&str, EnumValues<T>>,
            &impl Fn(&str) -> Option<&'a Value>,
        ),
        cache: &mut schema::ValidationCache<'a>,
        assembly: Option<&ValidationSources>,
        mut report: impl FnMut(Option<usize>, &str, DefaultFinding<'a>) -> Result<(), E>,
    ) -> Result<(), E> {
        let origins = assembly.map(|s| &s.origins);
        let shape = &self.shapes[root];
        // Aggregate validation owns forbidden aggregate and member locations.
        let namespace = mixins::namespace(root);
        if let Some(value) = default_value(root)
            && !self.forbids_aggregate_default(shape, namespace, None)
            && sources.can_check_value(root, cache)
            && !sources.checked_defaults.borrow().contains(root)
            && let Some(kind) = self.default_finding(
                root,
                root,
                value,
                (enum_values, sources.application_wires(root, root, origins)),
                cache,
            )
        {
            report(None, root, kind)?;
        }
        let ResolvedShape::Structure(members) = shape else {
            return Ok(());
        };
        let mut id = String::new();
        for (i, (member, earlier)) in member_spellings(members).enumerate() {
            if earlier.is_some() {
                continue;
            }
            set_member_id(&mut id, root, &member.name);
            if sources.checked_defaults.borrow().contains(&id) {
                continue;
            }
            let target = if member.target.is_empty() {
                let Some(target) = assembly.and_then(|s| s.restricted_member_target(&id)) else {
                    continue;
                };
                target
            } else {
                &member.target
            };
            let value = default_value(&id);
            let target_default = default_value(target);
            if (value.is_none() && target_default.is_none())
                || self.is_invalid_structure_default_target(namespace, target)
            {
                continue;
            }
            let finding = value
                .filter(|_| sources.can_check_value(&id, cache))
                .and_then(|value| {
                    self.default_finding(
                        &id,
                        target,
                        value,
                        (enum_values, sources.application_wires(&id, target, origins)),
                        cache,
                    )
                });
            // Blob warnings precede a mismatch; zero warnings yield to it.
            let deferred = match finding {
                Some(
                    kind @ DefaultFinding::Warning(schema::ConstraintError::InvalidBlobEncoding),
                ) => {
                    report(Some(i), &id, kind)?;
                    None
                }
                Some(DefaultFinding::Warning(_)) | None => finding,
                Some(kind) => {
                    report(Some(i), &id, kind)?;
                    continue;
                }
            };
            // An invalid parent can hide an inherited default, so absence is uncertain.
            let mismatch = (sources.is_effective_default_known(&id, cache)
                && (value.is_some() || sources.is_inheritance_known(root, &id))
                && sources.is_effective_default_known(target, cache)
                && (target_default.is_some() || sources.is_inheritance_known(target, target)))
            .then(|| member_default_mismatch(&id, target_default, value))
            .flatten();
            if let Some(kind) = mismatch.map(DefaultFinding::Error).or(deferred) {
                report(Some(i), &id, kind)?;
            }
        }
        Ok(())
    }

    // Most members and targets have no default. Index only effective
    // applications, including nulls. A local trait set shadows the prelude.
    fn default_lookup<'a>(&'a self) -> impl Fn(&str) -> Option<&'a Value> {
        let values: HashMap<_, _> = self
            .traits
            .iter()
            .filter_map(|(id, traits)| traits.get(ID).map(|value| (id.as_str(), value)))
            .collect();
        move |id| {
            values.get(id).copied().or_else(|| {
                let value = schema::prelude_traits(id)?.get(ID)?;
                (!self.traits.contains_key(id)).then_some(value)
            })
        }
    }

    fn default_finding<'a, T>(
        &'a self,
        id: &str,
        target: &str,
        value: &'a Value,
        (enum_values, local_wires): (&BTreeMap<&str, EnumValues<T>>, Option<&EnumValues<usize>>),
        cache: &mut schema::ValidationCache<'a>,
    ) -> Option<DefaultFinding<'a>> {
        let shape = self.shapes.get(target);
        let catalog = prelude::lookup(target);
        let keyword = local_wires
            .map(EnumValues::keyword)
            .or_else(|| self.default_target_kind(target))?;
        if matches!(keyword, "operation" | "service" | "resource") {
            return Some(DefaultFinding::Error(Kind::InvalidDefaultTarget(
                id.to_owned(),
            )));
        }
        if let Some(kind) = check_number(id, value) {
            return Some(DefaultFinding::Error(kind));
        }
        let valid = match (value, shape) {
            (Value::Null, _) => id != target,
            _ if let Some(wires) = local_wires => wires.allows_value(id, value),
            (_, Some(ResolvedShape::Enum(..))) => enum_values
                .get(target)
                .is_some_and(|values| values.allows_value(id, value)),
            (Value::Array(items), _) => items.is_empty() && matches!(keyword, "list" | "document"),
            (Value::Object(items), _) => items.is_empty() && matches!(keyword, "map" | "document"),
            (Value::String(_), _) if keyword == "enum" => catalog?.members.iter().any(|member| {
                self.schema_traits(&format!("{target}${}", member.name))
                    .get(ENUM_VALUE)
                    == Some(value)
            }),
            _ => is_scalar_value(keyword, value),
        };
        if !valid {
            return Some(DefaultFinding::Error(Kind::InvalidDefaultValue(
                id.to_owned(),
            )));
        }
        let status = cache.constraint_status(id);
        // Disputed defaults can still prove a root error, but have no effective value.
        if status.is_unavailable(ID) {
            return None;
        }
        let member = (id != target).then(|| (self.schema_traits(id), status));
        let target = (self.schema_traits(target), cache.constraint_status(target));
        let error = schema::constraint_error(self, cache, keyword, value, |key| {
            schema::effective_constraint(key, member, target)
        })?;
        if matches!(error, schema::ConstraintError::InvalidBlobEncoding)
            || matches!(value, Value::Number(number) if metadata::compare_numbers(number, "0").is_eq())
        {
            Some(DefaultFinding::Warning(error))
        } else {
            Some(DefaultFinding::Error(Kind::DefaultConstraint(
                id.to_owned(),
                error.into_reason(),
            )))
        }
    }

    fn find_default_value<T>(
        &self,
        id: &str,
        target: &str,
        keyword: &str,
        value: Option<&Value>,
        (enum_values, local_wires): (&BTreeMap<&str, EnumValues<T>>, Option<&EnumValues<usize>>),
    ) -> Option<Kind> {
        let value = value?;
        if matches!(keyword, "operation" | "service" | "resource") {
            return Some(Kind::InvalidDefaultTarget(id.to_owned()));
        }
        check_default_value(id, target, keyword, value, |value| {
            if let Some(wires) = local_wires {
                wires.allows_value(id, value)
            } else if self.shapes.contains_key(target) {
                enum_values
                    .get(target)
                    .is_some_and(|values| values.allows_value(id, value))
            } else {
                matches!(value, Value::String(_))
                    && prelude::lookup(target).is_some_and(|shape| {
                        shape.members.iter().any(|member| {
                            self.schema_traits(&format!("{target}${}", member.name))
                                .get(ENUM_VALUE)
                                == Some(value)
                        })
                    })
            }
        })
    }

    pub(super) fn default_target_kind(&self, target: &str) -> Option<&'static str> {
        self.shapes
            .get(target)
            .map(ResolvedShape::keyword)
            .or_else(|| prelude::lookup(target).map(|shape| shape.kind))
    }
}

pub(super) fn check_occurrence<E>(
    model: &Model,
    root: &str,
    definition: &ResolvedShape,
    (source, origin): (&str, &Origin<'_>),
    (scope, complete): (TargetKinds<'_, '_>, bool),
    checks: Checks<'_, '_>,
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    let Some(owner) = scope
        .local_declaration(root)
        .filter(|_| checks.0.local.is_some())
    else {
        return Ok(());
    };
    let occurrence = Occurrence {
        model,
        definition,
        owner,
        scope,
        checks,
    };
    let check = |id: &str, target: &str, index: Option<usize>, emit: &mut Emit<'_, E>| {
        let is_resolved = index.is_none_or(|i| {
            scope.has_local_member_target(
                id,
                origin.member_target(definition, i),
                &checks.0.occurrences,
            )
        }) && !target.is_empty()
            && target != crate::UNIT;
        occurrence.check(
            id,
            target,
            is_resolved,
            (
                index.is_some(),
                complete && checks.0.is_inheritance_known(root, id),
            ),
            || origin.default_range(source, definition, index),
            emit,
        )
    };
    check(root, root, None, emit)?;
    let mut id = String::new();
    for (index, (member, earlier)) in member_spellings(definition.members()).enumerate() {
        if earlier.is_none() {
            set_member_id(&mut id, root, &member.name);
            check(&id, &member.target, Some(index), emit)?;
        }
    }
    Ok(())
}

struct Occurrence<'a, 'd, 'id> {
    model: &'a Model,
    definition: &'a ResolvedShape,
    owner: DeclarationSite<'a, 'd>,
    scope: TargetKinds<'a, 'd>,
    checks: Checks<'a, 'id>,
}

struct DefaultTarget<'a> {
    keyword: &'static str,
    wires: Option<&'a EnumValues<usize>>,
    required: Option<(&'a Value, Option<&'a traits::Site>)>,
}

impl Occurrence<'_, '_, '_> {
    fn select_target(&self, target: &str, application_file: usize) -> Option<DefaultTarget<'_>> {
        let (defaults, _) = self.checks;
        let selected = if let Some((_, declaration)) = self.scope.local_declaration(target) {
            let selected = defaults.occurrences.select_root(
                target,
                [application_file, self.owner.0],
                Some(declaration.file_index),
            );
            Some((selected.file()?, declaration))
        } else {
            None
        };
        let keyword = selected
            .and_then(|(file, declaration)| declaration.in_file(file))
            .map(|shape| shape.kind.keyword())
            .or_else(|| self.model.default_target_kind(target))?;
        let wires = selected.and_then(|(file, _)| defaults.wires_at(target, file));
        let required = self.root_default(target, selected);
        Some(DefaultTarget {
            keyword,
            wires,
            required,
        })
    }

    fn root_default(
        &self,
        target: &str,
        selected: Option<DeclarationSite<'_, '_>>,
    ) -> Option<(&Value, Option<&traits::Site>)> {
        let (defaults, _) = self.checks;
        if let Some(site) = selected {
            if let GroupApplication::Known(local) = defaults.group_application(target, site.0, None)
            {
                return Some((local.value.as_ref()?, Some(&local.location)));
            }
            if let Some(inherited) = defaults.inherited_at(target, site.0, None) {
                return match inherited {
                    InheritedDefault::Known(value) => Some((value, None)),
                    InheritedDefault::Absent | InheritedDefault::Unavailable => None,
                };
            }
            if site.0 != site.1.file_index || defaults.occurrences.is_incompatible(target) {
                return None;
            }
        }
        defaults
            .is_merged_default_known(target)
            .then(|| self.inherited_default(target).map(|value| (value, None)))
            .flatten()
    }

    fn inherited_default(&self, id: &str) -> Option<&Value> {
        // A direct application on another occurrence cannot supply inheritance.
        if self.checks.0.locations.contains_key(id) {
            return None;
        }
        self.model.schema_traits(id).get(ID)
    }

    fn check<E>(
        &self,
        id: &str,
        target: &str,
        is_resolved: bool,
        (is_member, is_complete): (bool, bool),
        primary: impl Fn() -> SourceRange,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let (defaults, enum_values) = self.checks;
        if !self.scope.uses_occurrence_default(id, target, defaults) {
            return Ok(());
        }
        let is_canonical = self.owner.0 == self.owner.1.file_index;
        if is_canonical {
            let _ = defaults.checked_defaults.borrow_mut().insert(id.into());
        }
        let mut report =
            |file, value: Option<&Value>, location: Option<&traits::Site>, complete| {
                let selected = is_resolved
                    .then(|| self.select_target(target, file))
                    .flatten();
                if forbids_default(
                    self.definition,
                    is_member,
                    selected.as_ref().map(|t| t.keyword),
                ) {
                    if value.is_some() || location.is_some() {
                        emit(Diagnostic {
                            kind: Kind::InvalidDefaultTarget(id.to_owned()),
                            primary: primary(),
                            related: location.map(traits::Site::to_range),
                        })?;
                    }
                    return Ok(());
                }
                let Some(selected) = selected else {
                    return Ok(());
                };
                let site = || location.map_or_else(&primary, traits::Site::to_range);
                if let Some(kind) = self.model.find_default_value(
                    id,
                    target,
                    selected.keyword,
                    value,
                    (enum_values, selected.wires),
                ) {
                    let is_warning = matches!(kind, Kind::InvalidBlobEncoding(_));
                    emit(Diagnostic {
                        kind,
                        primary: site(),
                        related: None,
                    })?;
                    if !is_warning {
                        return Ok(());
                    }
                }
                if is_member
                    && complete
                    && let Some((required, related)) = selected.required
                    && let Some(kind) = member_default_mismatch(id, Some(required), value)
                {
                    emit(Diagnostic {
                        kind,
                        primary: site(),
                        related: related.map(traits::Site::to_range),
                    })?;
                }
                Ok(())
            };
        if is_complete
            && matches!(
                defaults.group_application(id, self.owner.0, None),
                GroupApplication::Absent
            )
        {
            let inherited = match defaults.inherited_at(id, self.owner.0, None) {
                Some(InheritedDefault::Unavailable) => None,
                Some(InheritedDefault::Known(value)) => Some(Some(value)),
                None if is_canonical => Some(self.inherited_default(id)),
                Some(InheritedDefault::Absent) | None => Some(None),
            };
            if let Some(value) = inherited {
                report(self.owner.0, value, None, true)?;
            }
        }
        for (file, local) in defaults.applications(id, self.owner.0) {
            local.checked.set(true);
            report(
                file,
                local.value.as_ref(),
                Some(&local.location),
                local.complete,
            )?;
        }
        Ok(())
    }
}

pub(super) fn forbids_default(
    owner: &ResolvedShape,
    is_member: bool,
    target_kind: Option<&str>,
) -> bool {
    if is_member {
        !matches!(owner, ResolvedShape::Structure(_))
            || target_kind.is_some_and(is_invalid_structure_default_kind)
    } else {
        matches!(owner, ResolvedShape::Structure(_) | ResolvedShape::Union(_))
    }
}

fn member_default_mismatch(
    id: &str,
    required: Option<&Value>,
    value: Option<&Value>,
) -> Option<Kind> {
    (value != Some(&Value::Null)
        && required
            .is_some_and(|required| !value.is_some_and(|v| metadata::are_equal(v, required))))
    .then(|| Kind::DefaultMismatch(id.to_owned()))
}

fn check_default_value(
    id: &str,
    target: &str,
    keyword: &str,
    value: &Value,
    enum_accepts: impl FnOnce(&Value) -> bool,
) -> Option<Kind> {
    if let Some(kind) = check_number(id, value) {
        return Some(kind);
    }
    let valid = match value {
        Value::Null => id != target,
        _ if matches!(keyword, "enum" | "intEnum") => enum_accepts(value),
        Value::Array(items) => items.is_empty() && matches!(keyword, "list" | "document"),
        Value::Object(items) => items.is_empty() && matches!(keyword, "map" | "document"),
        Value::String(text) if keyword == "blob" && base64_len(text).is_none() => {
            return Some(Kind::InvalidBlobEncoding(id.to_owned()));
        }
        _ => is_scalar_value(keyword, value),
    };
    (!valid).then(|| Kind::InvalidDefaultValue(id.to_owned()))
}

impl CheckedEnums<'_> {
    /// Check defaults and inheritance using the collected enum wire values.
    ///
    /// # Errors
    /// Returns the first forbidden, incompatible or missing default.
    pub fn validate_defaults(&self) -> Result<(), Kind> {
        let sources = Sources::default();
        let mut cache = schema::ValidationCache::default();
        let default_value = self.model.default_lookup();
        for root in self.model.shapes.keys() {
            self.model.visit_defaults(
                root,
                &sources,
                (&self.values, &default_value),
                &mut cache,
                None,
                |_, _, finding| match finding {
                    DefaultFinding::Warning(_) => Ok(()),
                    DefaultFinding::Error(kind) => Err(kind),
                },
            )?;
        }
        Ok(())
    }
}

fn is_timestamp_string(text: &str) -> bool {
    let Some(utc) = text.strip_suffix('Z') else {
        return false;
    };
    // Check the original precision before the shared parser reduces it to milliseconds.
    let fraction = utc.split_once('.').map_or("", |(_, fraction)| fraction);
    if fraction.len() > 9 {
        return false;
    }
    let Some((seconds, _)) = timestamp::parse_rfc3339(text) else {
        return false;
    };
    match seconds {
        -62_135_596_800..253_402_300_799 => true,
        253_402_300_799 => fraction.trim_end_matches('0') <= "999",
        _ => false,
    }
}

pub(super) fn is_scalar_value(keyword: &str, value: &Value) -> bool {
    match value {
        Value::Boolean(_) => matches!(keyword, "boolean" | "document"),
        Value::String(text) => match keyword {
            "string" | "blob" | "document" => true,
            "timestamp" => is_timestamp_string(text),
            "float" | "double" => matches!(text.as_str(), "Infinity" | "-Infinity" | "NaN"),
            _ => false,
        },
        Value::Number(text) => match keyword {
            "float" => text.parse::<f32>().is_ok_and(f32::is_finite),
            "double" => text.parse::<f64>().is_ok_and(f64::is_finite),
            "timestamp" => {
                !metadata::compare_numbers(text, "-62135596800").is_lt()
                    && !metadata::compare_numbers(text, "253402300799.999").is_gt()
            }
            "bigDecimal" | "document" => true,
            _ => is_integer_value(keyword, text),
        },
        _ => keyword == "document",
    }
}

pub(super) fn is_integer_value(keyword: &str, text: &str) -> bool {
    match keyword {
        "byte" => text.parse::<i8>().is_ok(),
        "short" => text.parse::<i16>().is_ok(),
        "integer" => text.parse::<i32>().is_ok(),
        "long" => text.parse::<i64>().is_ok(),
        "bigInteger" => !text.contains(['.', 'e', 'E']),
        _ => false,
    }
}

// The Java decoder allows omitted padding but rejects partial or extra padding.
pub(super) fn base64_len(text: &str) -> Option<usize> {
    let data = text.trim_end_matches('=');
    let padding = text.len() - data.len();
    (matches!((data.len() % 4, padding), (0, 0) | (2, 0 | 2) | (3, 0 | 1))
        && data
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/')))
    .then(|| data.len() / 4 * 3 + data.len() % 4 * 3 / 4)
}
