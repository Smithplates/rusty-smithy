use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};
use std::rc::Rc;

use rusty_smithy_ast::EnumKind;
use rusty_smithy_parser::is_valid_number;

use crate::{
    Diagnostic, DiagnosticKind, Emit, MetadataValue, Model, ResolvedShape, SourceRange,
    ValidationSources,
    aggregate::{Aggregate, NamedOrigin, Origin},
    metadata, traits,
};

/// Absolute trait ID used by both enum kinds.
pub const ENUM_VALUE: &str = "smithy.api#enumValue";
/// Implicit target of enum members.
pub const UNIT: &str = "smithy.api#Unit";

#[derive(Default)]
pub(super) struct LocalWires {
    // An application with no co-located declaration can supplement any occurrence.
    shared: Wires,
    grouped: HashMap<usize, Wires>,
    disputed_groups: HashMap<usize, HashSet<String>>,
    pub(super) checked: HashMap<String, HashMap<usize, Rc<EnumValues<usize>>>>,
    findings: HashSet<(DiagnosticKind, SourceRange, Option<SourceRange>)>,
}

pub(super) type Wires = HashMap<String, Wire>;

pub(super) enum Wire {
    Known(MetadataValue, traits::Origin),
    Unavailable,
}

impl LocalWires {
    pub(super) fn note_unavailable(&mut self, group: usize, id: &str) {
        drop(
            self.grouped
                .entry(group)
                .or_default()
                .insert(id.into(), Wire::Unavailable),
        );
    }

    pub(super) fn dispute(&mut self, group: usize, id: String) {
        let _ = self.disputed_groups.entry(group).or_default().insert(id);
    }

    pub(super) fn finish_group_wire(
        &mut self,
        group: usize,
        id: String,
        value: MetadataValue,
        origin: traits::Origin,
    ) {
        let wire = if self
            .disputed_groups
            .get(&group)
            .is_some_and(|ids| ids.contains(&id))
        {
            Wire::Unavailable
        } else {
            Wire::Known(value, origin)
        };
        drop(self.grouped.entry(group).or_default().insert(id, wire));
    }

    pub(super) fn emit_finding<E>(
        &mut self,
        diagnostic: Diagnostic,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        if self.findings.insert((
            diagnostic.kind.clone(),
            diagnostic.primary.clone(),
            diagnostic.related.clone(),
        )) {
            emit(diagnostic)?;
        }
        Ok(())
    }

    pub(super) fn record_shared(
        &mut self,
        id: &str,
        value: Option<&MetadataValue>,
        origin: traits::Origin,
    ) {
        let _ = self
            .shared
            .entry(id.to_owned())
            .and_modify(|previous| {
                if !matches!((&*previous, value), (Wire::Known(a, _), Some(b)) if metadata::are_equal(a, b)) {
                    *previous = Wire::Unavailable;
                }
            })
            .or_insert_with(|| value.cloned().map_or(Wire::Unavailable, |value| Wire::Known(value, origin)));
    }

    pub(super) fn application(&self, group: usize, id: &str) -> Option<&Wire> {
        let local = self.grouped.get(&group).and_then(|wires| wires.get(id));
        let shared = self.shared.get(id);
        match (local, shared) {
            (Some(Wire::Known(a, _)), Some(Wire::Known(b, _))) if metadata::are_equal(a, b) => {
                local
            }
            (Some(_), Some(_)) => Some(&Wire::Unavailable),
            (Some(wire), None) | (None, Some(wire)) => Some(wire),
            (None, None) => None,
        }
    }
}

fn integer_value(id: &str, value: Option<&MetadataValue>) -> Result<i32, DiagnosticKind> {
    let invalid = || DiagnosticKind::InvalidEnumValue(id.into(), "signed 32-bit integer");
    let Some(MetadataValue::Number(text)) = value else {
        return Err(invalid());
    };
    if !is_valid_number(text) {
        return Err(invalid());
    }
    text.parse().map_err(|_| invalid())
}

impl Model {
    /// Whether a local string enum member still has its inferred wire value.
    #[must_use]
    pub fn is_inferred_enum_value(&self, target: &str) -> bool {
        self.inferred_enum_values.contains(target)
            && self
                .traits
                .get(target)
                .is_some_and(|traits| has_inferred_value(target, traits.get(ENUM_VALUE)))
    }

    pub(super) fn clear_inferred_enum_values(&mut self) {
        for target in std::mem::take(&mut self.inferred_enum_values) {
            if let Entry::Occupied(mut entry) = self.traits.entry(target)
                && has_inferred_value(entry.key(), entry.get().get(ENUM_VALUE))
            {
                drop(entry.get_mut().remove(ENUM_VALUE));
                if entry.get().is_empty() {
                    drop(entry.remove());
                }
            }
        }
    }

    pub(super) fn infer_enum_values(&mut self, sources: &ValidationSources) {
        for (root, shape) in &self.shapes {
            if let ResolvedShape::Enum(EnumKind::String, members) = shape {
                for member in members {
                    let id = format!("{root}${}", member.name);
                    // A rejected mixin need not leave this member's value uncertain.
                    if !sources.constraint_status(&id).is_unavailable(ENUM_VALUE) {
                        let _ = self
                            .traits
                            .entry(id.clone())
                            .or_default()
                            .entry(ENUM_VALUE.into())
                            .or_insert_with(|| {
                                if let Some(names) = self.inherited.get_mut(&id) {
                                    let _ = names.insert(ENUM_VALUE.into());
                                } else {
                                    let _ = self.inferred_enum_values.insert(id);
                                }
                                MetadataValue::String(member.name.clone())
                            });
                    }
                }
            }
        }
    }

    pub(super) fn check_enums<'a, E>(
        &self,
        ordered: &'a [(&str, Aggregate<'_>)],
        sources: &ValidationSources,
        emit: &mut Emit<'_, E>,
    ) -> Result<BTreeMap<&'a str, EnumValues<usize>>, E> {
        let mut checked = BTreeMap::new();
        for (source, aggregate) in ordered {
            let Some((root, Origin::Named(origin))) = &aggregate.definition else {
                continue;
            };
            if !matches!(self.shapes[root], ResolvedShape::Enum(..)) {
                continue;
            }
            let values = if let Some(values) = sources
                .defaults
                .enum_wires
                .checked
                .get(root)
                .and_then(|occurrences| occurrences.get(&aggregate.file_index))
            {
                values.as_ref().clone()
            } else {
                self.check_enum(
                    root,
                    (source, origin),
                    sources,
                    !sources.defaults.incomplete_mixins.contains(root),
                    emit,
                )?
            };
            drop(checked.insert(root.as_str(), values));
        }
        Ok(checked)
    }

    pub(super) fn check_enum<E>(
        &self,
        root: &str,
        (source, origin): (&str, &NamedOrigin<'_>),
        sources: &ValidationSources,
        is_complete: bool,
        emit: &mut Emit<'_, E>,
    ) -> Result<EnumValues<usize>, E> {
        let resolved = &self.shapes[root];
        let ResolvedShape::Enum(kind, members) = resolved else {
            unreachable!("enum validation requires an enum");
        };
        let locations = &sources.enum_values;
        let locate = |index: usize| {
            let id = format!("{root}${}", members[index].name);
            sources
                .origins
                .get(&id)
                .and_then(|values| values.get(ENUM_VALUE))
                .map(|origin| origin.first.clone())
                .or_else(|| locations.get(&id).cloned())
                .unwrap_or_else(|| {
                    SourceRange::new(source, origin.member_name_span(resolved, Some(index)))
                })
        };
        let mut values = EnumValues::new(*kind);
        values.incomplete = !is_complete;
        let mut names = HashSet::new();
        for (i, member) in members.iter().enumerate() {
            if !names.insert(&member.name) {
                continue;
            }
            let id = format!("{root}${}", member.name);
            // Keep wire-value checks conservative even when trait presence is settled.
            if member.target != UNIT
                || sources.constraint_status(&id).is_unavailable(ENUM_VALUE)
                || (!is_complete && !locations.contains_key(&id))
            {
                values.incomplete = true;
                continue;
            }
            let value = self
                .traits
                .get(&id)
                .and_then(|traits| traits.get(ENUM_VALUE));
            if let Err((kind, related)) = values.check(&id, value, i) {
                emit(Diagnostic {
                    kind,
                    primary: locate(i),
                    related: related.copied().map(locate),
                })?;
            }
        }
        Ok(values)
    }
}

fn has_inferred_value(target: &str, value: Option<&MetadataValue>) -> bool {
    matches!(value, Some(MetadataValue::String(value))
        if target.split_once('$').is_some_and(|(_, name)| name == value))
}

/// Checks effective values within one enum, retaining the first occurrence.
#[derive(Clone, Debug)]
pub struct EnumValues<T> {
    kind: EnumKind,
    seen: BTreeMap<String, T>,
    // An unusable wire value prevents membership checks, but not type checks.
    incomplete: bool,
}

impl<T> EnumValues<T> {
    /// Start checking an enumeration.
    #[must_use]
    pub const fn new(kind: EnumKind) -> Self {
        Self {
            kind,
            seen: BTreeMap::new(),
            incomplete: false,
        }
    }

    /// Check a member after string inference and trait merging.
    ///
    /// # Errors
    /// Returns the diagnostic and, for duplicates, the first occurrence.
    pub fn check(
        &mut self,
        id: &str,
        value: Option<&MetadataValue>,
        location: T,
    ) -> Result<(), (DiagnosticKind, Option<&T>)> {
        let key = wire_key(self.kind, id, value).map_err(|kind| {
            self.incomplete = true;
            (kind, None)
        })?;
        match self.seen.entry(key.into_owned()) {
            Entry::Vacant(entry) => {
                let _ = entry.insert(location);
                Ok(())
            }
            Entry::Occupied(entry) => Err((
                DiagnosticKind::DuplicateEnumValue(id.into()),
                Some(entry.into_mut()),
            )),
        }
    }

    pub(super) fn allows_value(&self, id: &str, value: &MetadataValue) -> bool {
        wire_key(self.kind, id, Some(value))
            .is_ok_and(|key| self.incomplete || self.seen.contains_key(key.as_ref()))
    }
}

pub(super) fn wire_key<'a>(
    kind: EnumKind,
    id: &str,
    value: Option<&'a MetadataValue>,
) -> Result<Cow<'a, str>, DiagnosticKind> {
    match (kind, value) {
        (EnumKind::String, Some(MetadataValue::String(text))) if !text.is_empty() => {
            Ok(Cow::Borrowed(text))
        }
        (EnumKind::String, _) => Err(DiagnosticKind::InvalidEnumValue(
            id.into(),
            "nonempty string",
        )),
        (EnumKind::Integer, value) => {
            integer_value(id, value).map(|number| Cow::Owned(number.to_string()))
        }
    }
}

/// Pass-local enum wire values for validating defaults on the same model.
#[derive(Debug)]
pub struct CheckedEnums<'a> {
    pub(super) model: &'a Model,
    pub(super) values: BTreeMap<&'a str, EnumValues<()>>,
}

impl Model {
    /// Check effective enum values after [`Self::validate_aggregates`].
    ///
    /// # Errors
    /// Returns the first invalid, missing or duplicate enum wire value.
    pub fn validate_enum_values(&self) -> Result<CheckedEnums<'_>, DiagnosticKind> {
        let mut enums = BTreeMap::new();
        for (id, shape) in &self.shapes {
            if let ResolvedShape::Enum(kind, members) = shape {
                let mut values = EnumValues::new(*kind);
                for member in members {
                    let member_id = format!("{id}${}", member.name);
                    let value = self
                        .traits
                        .get(&member_id)
                        .and_then(|traits| traits.get(ENUM_VALUE));
                    values
                        .check(&member_id, value, ())
                        .map_err(|(kind, _)| kind)?;
                }
                drop(enums.insert(id.as_str(), values));
            }
        }
        Ok(CheckedEnums {
            model: self,
            values: enums,
        })
    }
}
