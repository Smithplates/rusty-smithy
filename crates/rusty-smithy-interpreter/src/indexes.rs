//! Protocol indexes apply to effective members, after mixin expansion.

use std::collections::{BTreeMap, BTreeSet};

use rusty_smithy_parser::is_valid_number;

use crate::{
    Diagnostic, DiagnosticKind as Kind, Emit, MemberIter, MetadataValue, Model, ResolvedShape,
    SourceRange, Traits, ValidationSources, aggregate::MemberCaseConflicts,
    metadata::parse_exact_decimal_i32,
};

/// Absolute trait ID represented by Smithy 2.1 member index shorthand.
pub const IDX: &str = "smithy.protocols#idx";
pub(super) const INDEXED: &str = "smithy.protocols#indexed";
const HEADER: &str = "smithy.api#eventHeader";
const PAYLOAD: &str = "smithy.api#eventPayload";
const STREAMING: &str = "smithy.api#streaming";
pub(super) const TRACKED: [&str; 5] = [IDX, INDEXED, HEADER, PAYLOAD, STREAMING];
// Only constructible discarded applications need a selector check after mixin expansion.
pub(super) type Conflicts = BTreeMap<String, Vec<SourceRange>>;

fn is_object_value(value: &MetadataValue) -> bool {
    matches!(value, MetadataValue::Object(_))
}

pub(super) fn is_constructible_trait(id: &str, value: &MetadataValue) -> bool {
    match id {
        IDX => parse_idx(value).is_some(),
        INDEXED => is_object_value(value),
        _ => true,
    }
}

fn parse_idx(value: &MetadataValue) -> Option<(i32, bool)> {
    let MetadataValue::Number(number) = value else {
        return None;
    };
    if !is_valid_number(number) {
        return None;
    }
    let is_decimal = number.contains(['.', 'e', 'E']);
    let index = if is_decimal {
        parse_exact_decimal_i32(number)?
    } else {
        number.parse().ok()?
    };
    Some((index, is_decimal))
}

fn wire_index((index, is_decimal): (i32, bool)) -> Option<u16> {
    // The provider accepts exact decimals; the integer trait definition does not.
    u16::try_from(index).ok().filter(|&n| n != 0 && !is_decimal)
}

impl ValidationSources {
    // Discarded values can establish eligibility, never a policy or an index.
    pub(super) fn check_discarded_index(
        &mut self,
        id: &str,
        target: &str,
        value: &MetadataValue,
        location: &crate::traits::Site,
    ) -> Option<Kind> {
        let conflicts = match id {
            IDX => &mut self.conflicting_indexes,
            INDEXED => &mut self.conflicting_policies,
            _ => return None,
        };
        let (constructible, error) = classify_application(id, target, value);
        if constructible {
            conflicts
                .entry(target.into())
                .or_default()
                .push(location.to_range());
        }
        error
    }
}

fn classify_application(id: &str, target: &str, value: &MetadataValue) -> (bool, Option<Kind>) {
    match id {
        IDX => {
            let parsed = parse_idx(value);
            let error = parsed
                .and_then(wire_index)
                .is_none()
                .then(|| Kind::IndexRange(target.into()));
            (parsed.is_some(), error)
        }
        INDEXED if !is_object_value(value) => {
            (false, Some(Kind::InvalidIndexedValue(target.into())))
        }
        _ => (true, None),
    }
}

fn check_discarded_targets<E>(
    conflicts: &Conflicts,
    eligible: impl Fn(&str) -> bool,
    error: fn(String) -> Kind,
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    for (id, ranges) in conflicts {
        if !eligible(id) {
            for primary in ranges {
                emit(Diagnostic {
                    kind: error(id.clone()),
                    primary: primary.clone(),
                    related: None,
                })?;
            }
        }
    }
    Ok(())
}

fn check_index<E>(
    id: &str,
    value: &MetadataValue,
    eligible: bool,
    emit: &mut impl FnMut(&str, Kind) -> Result<(), E>,
) -> Result<Option<u16>, E> {
    let Some(parsed) = parse_idx(value) else {
        emit(id, Kind::IndexRange(id.into()))?;
        return Ok(None);
    };
    if !eligible {
        emit(id, Kind::IndexTarget(id.into()))?;
    }
    let index = wire_index(parsed);
    if index.is_none() {
        emit(id, Kind::IndexRange(id.into()))?;
    }
    Ok(index.filter(|_| eligible))
}

fn ambiguous_names(
    id: &str,
    shape: Option<&ResolvedShape>,
    conflicts: &MemberCaseConflicts<'_>,
) -> BTreeSet<String> {
    conflicts
        .get(id)
        .into_iter()
        .flatten()
        .filter_map(|&i| shape?.members().get(i))
        .map(|member| member.name.to_ascii_lowercase())
        .collect()
}

fn check_sequence<E>(
    mut indexes: Vec<(u16, String)>,
    has_unknown_index: bool,
    emit: &mut impl FnMut(&str, Kind) -> Result<(), E>,
) -> Result<(), E> {
    indexes.sort_unstable();
    let mut last = 0;
    for (index, key) in indexes {
        if index == last {
            emit(&key, Kind::DuplicateIndex(key.clone(), index))?;
        } else if !has_unknown_index && index > last + 1 {
            emit(&key, Kind::IndexGap(key.clone(), last + 1, index - 1))?;
        }
        last = index;
    }
    Ok(())
}

impl Model {
    /// Check effective protocol indexes in a constructed or deserialized model.
    /// Call after [`Self::validate_aggregates`].
    ///
    /// # Errors
    /// Returns the first invalid application or non-contiguous member set.
    pub fn validate_indexes(&self) -> Result<(), Kind> {
        self.visit_protocol_index_errors(|_, kind| Err(kind))
    }

    /// Visit the affected shape or member ID and each protocol index failure.
    ///
    /// # Errors
    /// Stops at the first error returned by `report`.
    pub fn visit_protocol_index_errors<E>(
        &self,
        mut report: impl FnMut(&str, Kind) -> Result<(), E>,
    ) -> Result<(), E> {
        self.visit_index_errors(
            true,
            None,
            &MemberCaseConflicts::new(),
            &ValidationSources::default(),
            &mut report,
        )
    }

    pub(super) fn check_indexes<E>(
        &self,
        location: impl Fn(&str) -> SourceRange,
        sources: &ValidationSources,
        case_conflicts: &MemberCaseConflicts<'_>,
        incomplete: Option<&BTreeSet<String>>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let mut report = |id: &str, kind| {
            let marker = match kind {
                Kind::IndexedTarget(_) | Kind::InvalidIndexedValue(_) => Some(INDEXED),
                Kind::MissingIndex(_) => None,
                _ => Some(IDX),
            };
            let primary = marker
                .and_then(|marker| sources.origins.get(id)?.get(marker))
                .map_or_else(|| location(id), |origin| origin.first.to_range());
            emit(Diagnostic {
                kind,
                primary,
                related: None,
            })
        };
        self.visit_index_errors(false, incomplete, case_conflicts, sources, &mut report)?;
        check_discarded_targets(
            &sources.conflicting_indexes,
            |id| {
                id.split_once('$')
                    .is_some_and(|(root, _)| self.is_index_container(root))
            },
            Kind::IndexTarget,
            emit,
        )?;
        check_discarded_targets(
            &sources.conflicting_policies,
            |id| matches!(self.shapes.get(id), Some(ResolvedShape::Service(_))),
            Kind::IndexedTarget,
            emit,
        )
    }

    fn is_index_container(&self, id: &str) -> bool {
        matches!(
            self.shapes.get(id),
            Some(ResolvedShape::Structure(_) | ResolvedShape::Union(_))
        ) && !self.is_mixin(id)
    }

    fn visit_index_errors<E>(
        &self,
        constructed: bool,
        incomplete: Option<&BTreeSet<String>>,
        case_conflicts: &MemberCaseConflicts<'_>,
        sources: &ValidationSources,
        emit: &mut impl FnMut(&str, Kind) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut candidates = BTreeMap::<_, BTreeSet<_>>::new();
        let mut indexed_services = Vec::new();
        for (id, traits) in &self.traits {
            if let Some(value) = traits.get(INDEXED) {
                if !is_object_value(value) {
                    emit(id, Kind::InvalidIndexedValue(id.clone()))?;
                } else if matches!(self.shapes.get(id), Some(ResolvedShape::Service(_))) {
                    if !sources.is_disputed(id, INDEXED) {
                        indexed_services.push(id.as_str());
                    }
                } else {
                    emit(id, Kind::IndexedTarget(id.clone()))?;
                }
            }
            if let Some(value) = traits.get(IDX) {
                if let Some((root, _)) = id.split_once('$') {
                    let _ = candidates.entry(root).or_default().insert(id.as_str());
                } else {
                    let _ = check_index(id, value, false, emit)?;
                }
            }
        }
        // An omitted mixin can hide privacy and other relationship markers.
        let is_unproven = |id: &str| sources.defaults.has_unproven_relationships(id, incomplete);
        for id in self.service_closure(indexed_services, Some(case_conflicts), is_unproven) {
            let _ = candidates.entry(id).or_default();
        }
        for (id, mut applications) in candidates {
            let shape = self.shapes.get(id);
            let is_structure = matches!(shape, Some(ResolvedShape::Structure(_)));
            let eligible = self.is_index_container(id);
            let has_complete_members = !sources.defaults.incomplete_mixins.contains(id);
            let check_continuity = eligible && has_complete_members;
            if !check_continuity && applications.is_empty() {
                continue;
            }
            let mut indexes = Vec::new();
            let mut missing = Vec::new();
            let ambiguous = ambiguous_names(id, shape, case_conflicts);
            let mut has_unknown_index = !ambiguous.is_empty();
            let mut members = shape.map(|shape| self.members_with_traits(id, shape));
            while let Some((key, member, traits)) =
                members.as_mut().and_then(MemberIter::next_keyed)
            {
                let is_ambiguous =
                    !ambiguous.is_empty() && ambiguous.contains(&member.name.to_ascii_lowercase());
                let Some(value) = traits.and_then(|values| values.get(IDX)) else {
                    // A failed application is not a missing index. Its correction
                    // could fill a gap, but cannot resolve errors on siblings.
                    if sources.is_disputed(&key, IDX) {
                        has_unknown_index = true;
                        continue;
                    }
                    if check_continuity
                        && !is_ambiguous
                        && !is_unproven(&member.target)
                        && let Some(shape) = shape
                        && let Some(kind) = self
                            .eligible_member_target_kind(id, shape, member)
                            .or_else(|| (constructed && member.target.is_empty()).then_some(""))
                        && self.requires_index(
                            is_structure,
                            &key,
                            traits,
                            &member.target,
                            kind,
                            sources,
                        )
                    {
                        missing.push(key);
                    }
                    continue;
                };
                let _ = applications.remove(key.as_str());
                // Validate the retained application, but neither conflicting value
                // establishes a position in the member sequence.
                if let Some(index) = check_index(&key, value, eligible, emit)?
                    && !is_ambiguous
                    && !sources.is_disputed(&key, IDX)
                {
                    indexes.push((index, key));
                } else {
                    has_unknown_index = true;
                }
            }
            if has_complete_members && !applications.is_empty() {
                // Only applications matched to effective members can require continuity.
                for key in applications {
                    emit(key, Kind::IndexTarget(key.into()))?;
                }
                continue;
            }
            if !check_continuity {
                continue;
            }
            missing.sort_unstable();
            for key in missing {
                emit(&key, Kind::MissingIndex(key.clone()))?;
            }
            check_sequence(indexes, has_unknown_index, emit)?;
        }
        Ok(())
    }

    fn requires_index(
        &self,
        is_structure: bool,
        member: &str,
        traits: Option<&Traits>,
        target: &str,
        kind: &str,
        sources: &ValidationSources,
    ) -> bool {
        let may_apply = |key: &str, values: Option<&Traits>, id: &str| {
            sources.is_disputed(key, id)
                || values
                    .and_then(|values| values.get(id))
                    .is_some_and(is_object_value)
        };
        let is_event_exempt = is_structure && {
            let header = may_apply(member, traits, HEADER);
            let payload = may_apply(member, traits, PAYLOAD);
            // The prelude selectors match enum as string and intEnum as integer.
            match kind {
                "blob" | "string" | "enum" => header || payload,
                "boolean" | "byte" | "short" | "integer" | "intEnum" | "long" | "timestamp" => {
                    header
                }
                "structure" | "union" => payload,
                _ => false,
            }
        };
        !(is_event_exempt
            || (matches!(kind, "blob" | "union")
                && self.shapes.contains_key(target)
                && may_apply(target, self.traits.get(target), STREAMING)))
    }
}
