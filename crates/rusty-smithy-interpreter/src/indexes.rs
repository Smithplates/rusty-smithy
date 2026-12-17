//! Protocol indexes apply to effective members, after mixin expansion.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, MemberIter, MetadataValue, Model,
    ResolvedShape, SimpleType, SourceRange, Traits, aggregate::MemberCaseConflicts,
    metadata::parse_exact_decimal_i32, prelude, traits::Locations,
};

pub(super) const IDX: &str = "smithy.protocols#idx";
pub(super) const INDEXED: &str = "smithy.protocols#indexed";
// Trait ID, then target ID.
pub(super) type IndexLocations = BTreeMap<String, BTreeMap<String, SourceRange>>;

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
    let is_decimal = number.contains(['.', 'e', 'E']);
    let index = if is_decimal {
        parse_exact_decimal_i32(number)?
    } else {
        let digits = number.strip_prefix('-').unwrap_or(number);
        if !matches!(digits.as_bytes(), [b'0'] | [b'1'..=b'9', ..]) {
            return None;
        }
        number.parse().ok()?
    };
    Some((index, is_decimal))
}

fn check_index<E>(
    id: &str,
    value: &MetadataValue,
    eligible: bool,
    emit: &mut impl FnMut(&str, Kind) -> Result<(), E>,
) -> Result<Option<u16>, E> {
    let Some((index, is_decimal)) = parse_idx(value) else {
        emit(id, Kind::IndexRange(id.into()))?;
        return Ok(None);
    };
    if !eligible {
        emit(id, Kind::IndexTarget(id.into()))?;
    }
    // The provider accepts exact decimals; the integer trait definition does not.
    let index = u16::try_from(index).ok().filter(|&n| n != 0 && !is_decimal);
    if index.is_none() {
        emit(id, Kind::IndexRange(id.into()))?;
    }
    Ok(index.filter(|_| eligible))
}

impl Model {
    /// Check effective protocol indexes in a constructed or deserialized model.
    /// Call after [`Self::validate_aggregates`].
    ///
    /// # Errors
    /// Returns the first invalid application or non-contiguous member set.
    pub fn validate_indexes(&self) -> Result<(), Kind> {
        self.visit_index_errors(
            &MemberCaseConflicts::new(),
            &BTreeSet::new(),
            &mut |_, kind| Err(kind),
        )
    }

    pub(super) fn check_indexes<E>(
        &self,
        declarations: &Declarations<'_>,
        locations: &Locations,
        case_conflicts: &MemberCaseConflicts<'_>,
        incomplete_mixins: &BTreeSet<&str>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        self.visit_index_errors(case_conflicts, incomplete_mixins, &mut |id, kind| {
            let locations = match kind {
                Kind::IndexedTarget(_) | Kind::InvalidIndexedValue(_) => {
                    locations.indexes.get(INDEXED)
                }
                Kind::MissingIndex(_) => None,
                _ => locations.indexes.get(IDX),
            };
            let primary = locations
                .and_then(|ranges| ranges.get(id))
                .cloned()
                .unwrap_or_else(|| {
                    let (root, name) = id.split_once('$').unwrap_or((id, ""));
                    let declaration = &declarations[root];
                    let (source, text) = declaration
                        .member_locations
                        .get(name)
                        .copied()
                        .unwrap_or((declaration.source, &declaration.shape.name));
                    SourceRange::new(source, &text.span)
                });
            emit(Diagnostic {
                kind,
                primary,
                related: None,
            })
        })
    }

    fn visit_index_errors<E>(
        &self,
        case_conflicts: &MemberCaseConflicts<'_>,
        incomplete_mixins: &BTreeSet<&str>,
        emit: &mut impl FnMut(&str, Kind) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut candidates = BTreeMap::<_, BTreeSet<_>>::new();
        let mut indexed_services = Vec::new();
        for (id, traits) in &self.traits {
            if let Some(value) = traits.get(INDEXED) {
                if !is_object_value(value) {
                    emit(id, Kind::InvalidIndexedValue(id.clone()))?;
                } else if matches!(self.shapes.get(id), Some(ResolvedShape::Service(_))) {
                    indexed_services.push(id.as_str());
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
        for id in self.service_closure(indexed_services, Some(case_conflicts)) {
            let _ = candidates.entry(id).or_default();
        }
        for (id, mut applications) in candidates {
            let shape = self.shapes.get(id);
            let is_structure = matches!(shape, Some(ResolvedShape::Structure(_)));
            let eligible = (is_structure || matches!(shape, Some(ResolvedShape::Union(_))))
                && !self.is_mixin(id);
            let has_complete_members = !incomplete_mixins.contains(id);
            let check_continuity =
                eligible && has_complete_members && !case_conflicts.contains_key(id);
            if !check_continuity && applications.is_empty() {
                continue;
            }
            let mut indexes = Vec::new();
            let mut missing = Vec::new();
            let mut invalid = false;
            let mut members = shape.map(|shape| self.members_with_traits(id, shape));
            while let Some((key, member, traits)) =
                members.as_mut().and_then(MemberIter::next_keyed)
            {
                let Some(value) = traits.and_then(|values| values.get(IDX)) else {
                    if check_continuity && self.requires_index(is_structure, traits, &member.target)
                    {
                        missing.push(key);
                    }
                    continue;
                };
                let _ = applications.remove(key.as_str());
                if let Some(index) = check_index(&key, value, eligible, emit)? {
                    indexes.push((index, key));
                } else {
                    invalid |= eligible;
                }
            }
            if has_complete_members {
                // Only applications matched to effective members can require continuity.
                invalid |= !applications.is_empty();
                for key in applications {
                    emit(key, Kind::IndexTarget(key.into()))?;
                }
            }
            if invalid || !check_continuity {
                continue;
            }
            missing.sort_unstable();
            for key in missing {
                emit(&key, Kind::MissingIndex(key.clone()))?;
            }
            indexes.sort_unstable();
            let mut last = 0;
            for (index, key) in indexes {
                if index == last {
                    emit(&key, Kind::DuplicateIndex(key.clone(), index))?;
                } else if index > last + 1 {
                    emit(&key, Kind::IndexGap(key.clone(), last + 1, index - 1))?;
                }
                last = index;
            }
        }
        Ok(())
    }

    fn requires_index(&self, is_structure: bool, traits: Option<&Traits>, target: &str) -> bool {
        let shape = self.shapes.get(target);
        let kind = shape
            .map(ResolvedShape::keyword)
            .or_else(|| prelude::lookup(target).map(|shape| shape.kind));
        let Some(kind) = kind else {
            // Resolution has already diagnosed this target.
            return false;
        };
        let is_annotation = |values: &Traits, id| values.get(id).is_some_and(is_object_value);
        let is_event_exempt = is_structure
            && traits.is_some_and(|values| {
                let header = is_annotation(values, "smithy.api#eventHeader");
                let payload = is_annotation(values, "smithy.api#eventPayload");
                // The prelude selectors match enum as string and intEnum as integer.
                match kind {
                    "blob" | "string" | "enum" => header || payload,
                    "boolean" | "byte" | "short" | "integer" | "intEnum" | "long" | "timestamp" => {
                        header
                    }
                    "structure" | "union" => payload,
                    _ => false,
                }
            });
        !(is_event_exempt
            || (matches!(
                shape,
                Some(ResolvedShape::Simple(SimpleType::Blob) | ResolvedShape::Union(_))
            ) && self
                .traits
                .get(target)
                .is_some_and(|values| is_annotation(values, "smithy.api#streaming"))))
    }
}
