use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use rusty_smithy_ast::{Document, Shape};

use crate::{
    Declaration, Declarations, Diagnostic, DiagnosticKind as Kind, Emit, Model, ResolvedShape,
    Scope, ShapeId, SourceRange,
    aggregate::Origin,
    is_prelude_id,
    mixins::{self, Expansion, MemberOrigins, Parents, inherited_members},
    namespace, prelude, shapes,
};

#[derive(Default)]
pub(super) struct Index<'a> {
    /// First binding for lookup, including forward references.
    pub declarations: Declarations<'a>,
    /// Candidates by document, in source order, for file-local resolution.
    pub candidates: Vec<Vec<&'a Shape>>,
    pub roots: Spellings<'a>,
}

type CaseIndex<T> = BTreeMap<String, (String, T)>;
type Location<'a> = (&'a str, &'a Range<usize>);
pub(super) type Spellings<'a> = CaseIndex<Location<'a>>;

fn case_conflict<'a, T: Copy>(
    spellings: &'a mut CaseIndex<T>,
    spelling: &str,
    location: T,
) -> Option<(&'a str, T)> {
    let (first, original) = spellings
        .entry(spelling.to_ascii_lowercase())
        .or_insert_with(|| (spelling.into(), location));
    (first != spelling).then_some((first, *original))
}

fn case_diagnostic(
    kind: Kind,
    (file, span): Location<'_>,
    (original, original_span): Location<'_>,
) -> Diagnostic {
    Diagnostic {
        kind,
        primary: SourceRange::new(file, span),
        related: Some(SourceRange::new(original, original_span)),
    }
}

fn check_case<'a, E>(
    spellings: &mut Spellings<'a>,
    spelling: &str,
    source: &'a str,
    span: &'a Range<usize>,
    absolute: impl Fn(&str) -> String,
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    let location = (source, span);
    if let Some((first, original)) = case_conflict(spellings, spelling, location) {
        emit(case_diagnostic(
            Kind::ShapeIdConflict(absolute(spelling), absolute(first)),
            location,
            original,
        ))?;
    }
    Ok(())
}

fn reserved(id: &str, namespace: &str, name: &str) -> Option<Kind> {
    if !namespace.eq_ignore_ascii_case("smithy.api") {
        return None;
    }
    if is_prelude_id(id) {
        return Some(Kind::DuplicateShape(id.into()));
    }
    if let Some(original) = prelude::matching_name(name) {
        return Some(Kind::ShapeIdConflict(
            id.into(),
            format!("smithy.api#{original}"),
        ));
    }
    (namespace == "smithy.api").then(|| Kind::ReservedNamespace(id.into()))
}

impl Model {
    /// Check resolved declarations for case collisions and reserved prelude IDs.
    ///
    /// # Errors
    /// Returns the first identity conflict. Callers check ID syntax separately.
    pub fn validate_shape_identities(&self) -> Result<(), Kind> {
        let mut roots = CaseIndex::new();
        for (id, shape) in &self.shapes {
            if let Some(kind) = id
                .split_once('#')
                .and_then(|(namespace, name)| reserved(id, namespace, name))
            {
                return Err(kind);
            }
            if let Some((first, ())) = case_conflict(&mut roots, id, ()) {
                return Err(Kind::ShapeIdConflict(id.clone(), first.into()));
            }
            let mut members = CaseIndex::new();
            for member in shape.members() {
                if let Some((first, ())) = case_conflict(&mut members, &member.name, ()) {
                    return Err(Kind::ShapeIdConflict(
                        format!("{id}${}", member.name),
                        format!("{id}${first}"),
                    ));
                }
            }
        }
        Ok(())
    }
}

pub(super) fn index<'a, E>(
    files: &[(&'a str, &'a Document)],
    emit: &mut Emit<'_, E>,
) -> Result<Index<'a>, E> {
    let mut index = Index::default();
    let mut members = BTreeMap::new();
    for &(source, document) in files {
        let namespace = namespace(document);
        let mut local = BTreeMap::new();
        let mut candidates = Vec::new();
        for (shape, generated_by) in shapes(document) {
            let name = &shape.name;
            let id = format!("{namespace}#{}", name.value);
            let primary = || SourceRange::new(source, &name.span);
            if let Some(kind) = reserved(&id, namespace, &name.value) {
                emit(Diagnostic {
                    kind,
                    primary: primary(),
                    related: None,
                })?;
                continue;
            }
            let previous = local.get(&name.value).copied().or_else(|| {
                index
                    .declarations
                    .get(&id)
                    .filter(|d| d.generated_by != generated_by)
                    .map(|d| (d.source, &d.shape.name))
            });
            if let Some((file, original)) = previous {
                emit(Diagnostic {
                    kind: Kind::DuplicateShape(id),
                    primary: primary(),
                    related: Some(SourceRange::new(file, &original.span)),
                })?;
                continue;
            }
            check_case(
                &mut index.roots,
                &id,
                source,
                &name.span,
                str::to_owned,
                emit,
            )?;
            if !shape.kind.members().is_empty() {
                let spellings = members.entry((namespace, &name.value)).or_default();
                let mut local_members = BTreeMap::new();
                for member in shape.kind.members() {
                    let name = &member.name;
                    if let Some(&original) = local_members.get(&name.value) {
                        emit(case_diagnostic(
                            Kind::DuplicateShape(format!("{id}${}", name.value)),
                            (source, &name.span),
                            (source, original),
                        ))?;
                        continue;
                    }
                    let _ = local_members.insert(&name.value, &name.span);
                    check_case(
                        spellings,
                        &name.value,
                        source,
                        &name.span,
                        |name| format!("{id}${name}"),
                        emit,
                    )?;
                }
            }
            let _ = local.insert(&name.value, (source, name));
            let _ = index.declarations.entry(id).or_insert_with(|| Declaration {
                source,
                shape,
                inherited: BTreeMap::new(),
                generated_by,
            });
            candidates.push(shape);
        }
        index.candidates.push(candidates);
    }
    Ok(index)
}

pub(super) fn check_generated<'a, E>(
    mut roots: Spellings<'a>,
    ordered: &[(String, &'a str, Origin<'a>)],
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    for (id, source, origin) in ordered {
        if let Origin::Inline(_, span) = origin {
            check_case(&mut roots, id, source, span, str::to_owned, emit)?;
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct MemberCases<'a> {
    spellings: CaseIndex<(Location<'a>, bool)>,
    reported: BTreeSet<&'a str>,
}

impl<'a> MemberCases<'a> {
    pub(super) fn check<E>(
        &mut self,
        id: &str,
        source: &'a str,
        shape: &'a Shape,
        definition: &ResolvedShape,
        inherited: &MemberOrigins<'a>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        // An unresolved elision has no local target to collide with a parent.
        let resolved: BTreeSet<_> = definition
            .members()
            .iter()
            .filter(|m| !m.target.is_empty())
            .map(|m| &m.name)
            .collect();
        let parents = inherited
            .values()
            .map(|&(file, member)| (file, &member.name, true));
        let local = shape
            .kind
            .members()
            .iter()
            .filter(|member| resolved.contains(&member.name.value))
            .map(|member| (source, &member.name, false));
        for (file, name, is_inherited) in parents.chain(local) {
            let location = (file, &name.span);
            if let Some((first, (original, first_inherited))) =
                case_conflict(&mut self.spellings, &name.value, (location, is_inherited))
                // Explicit-only collisions were already checked during indexing.
                && (is_inherited || first_inherited)
                && self.reported.insert(&name.value)
            {
                let (mut later, mut earlier) = ((name.value.as_str(), location), (first, original));
                if is_inherited && !first_inherited {
                    std::mem::swap(&mut later, &mut earlier);
                }
                emit(case_diagnostic(
                    Kind::ShapeIdConflict(
                        format!("{id}${}", later.0),
                        format!("{id}${}", earlier.0),
                    ),
                    later.1,
                    earlier.1,
                ))?;
            }
        }
        Ok(())
    }
}

pub(super) fn parents(
    shape: &Shape,
    scope: Scope<'_>,
    declarations: &Declarations<'_>,
) -> Vec<String> {
    shape
        .mixins
        .iter()
        .map(|m| ShapeId::split(&m.value).resolve(scope, declarations).0)
        .collect()
}

pub(super) struct Candidate<'a> {
    pub id: String,
    pub source: &'a str,
    pub shape: &'a Shape,
    pub definition: ResolvedShape,
    pub parents: Vec<String>,
    pub entity_locations: crate::entity::Locations,
}

pub(super) fn unique_parents(parents: &[String]) -> impl Iterator<Item = &String> {
    let mut seen = BTreeSet::new();
    parents.iter().filter(move |&id| seen.insert(id))
}

pub(super) struct CheckedDefinitions<'a, 'm> {
    pub entity_graphs: Vec<Candidate<'a>>,
    pub unavailable: BTreeSet<&'m str>,
}

pub(super) fn check_definitions<'a, 'm, E>(
    repeated: Vec<Candidate<'a>>,
    model: &mut Model,
    mixins: &'m Parents,
    order: &[&'m str],
    declarations: &mut Declarations<'a>,
    emit: &mut Emit<'_, E>,
) -> Result<CheckedDefinitions<'a, 'm>, E> {
    let mut member_cases = BTreeMap::new();
    let mut entity_graphs = Vec::new();
    let Expansion {
        unavailable,
        mut failures,
    } = mixins::expand(model, order, mixins, declarations, &mut member_cases, emit)?;
    for mut candidate in repeated {
        candidate
            .entity_locations
            .check_candidate(&candidate, model, declarations, emit)?;
        let Candidate {
            id,
            source,
            shape,
            definition,
            parents,
            ..
        } = &mut candidate;
        let original = &declarations[id];
        // Parent order affects overrides. A repeated parent contributes only once.
        let first = mixins.get(id).map_or(&[][..], Vec::as_slice);
        let same_parents = unique_parents(first).eq(unique_parents(parents));
        // Java writes the last compatible declaration's local bindings.
        // Keep the first effective definition and its member order.
        let local = model
            .introduced_bindings
            .contains_key(id)
            .then(|| definition.clone());
        let composed = if parents.is_empty() {
            true
        } else if !same_parents && let Some(position) = mixins::repeated_cycle(id, parents, mixins)
        {
            emit(mixins::cycle_diagnostic(
                source,
                shape,
                &parents[position],
                position,
            ))?;
            false
        } else {
            match model.compose(definition, parents, Some(shape), |_, _, _| {}) {
                Ok(()) => true,
                Err((position, cause)) => {
                    let parent = &parents[position];
                    let kind = cause.diagnostic_kind(id, parent);
                    if failures
                        .entry(id.clone())
                        .or_default()
                        .insert((parent.clone(), cause))
                    {
                        emit(mixins::failure_diagnostic(
                            source,
                            shape,
                            parent,
                            position,
                            kind,
                            declarations,
                        ))?;
                    }
                    false
                }
            }
        };
        if composed {
            let cases = match member_cases.entry(id.clone()) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let cases = entry.insert(MemberCases::default());
                    cases.check(
                        id,
                        original.source,
                        original.shape,
                        &model.shapes[id],
                        &MemberOrigins::new(),
                        emit,
                    )?;
                    cases
                }
            };
            let inherited = inherited_members(parents, declarations);
            cases.check(id, source, shape, definition, &inherited, emit)?;
        }
        // A failed canonical expansion leaves only the local definition in the model.
        if !composed
            || !same_parents
            || !(unavailable.contains(id.as_str()) || model.shapes[id].is_equivalent(definition))
        {
            emit(Diagnostic {
                kind: Kind::IncompatibleShape(id.clone()),
                primary: SourceRange::new(source, &shape.name.span),
                related: Some(SourceRange::new(original.source, &original.shape.name.span)),
            })?;
        } else if let Some(local) = local {
            drop(model.introduced_bindings.insert(id.clone(), local));
        }
        if composed && definition.changes_entity_graph(&model.shapes[id]) {
            entity_graphs.push(candidate);
        }
    }
    Ok(CheckedDefinitions {
        entity_graphs,
        unavailable,
    })
}

impl ResolvedShape {
    fn is_equivalent(&self, other: &Self) -> bool {
        fn sorted_targets(shape: &ResolvedShape) -> Vec<(&str, &str)> {
            let mut targets: Vec<_> = shape
                .members()
                .iter()
                .map(|m| (m.name.as_str(), m.target.as_str()))
                .collect();
            targets.sort_unstable();
            targets
        }

        if self == other {
            return true;
        }
        // Only aggregate declaration order is incidental. Keep the original
        // vector intact for visitors, validation spans and serialization.
        if self.keyword() != other.keyword()
            || self.members().is_empty()
            || self.members().len() != other.members().len()
        {
            return false;
        }
        sorted_targets(self) == sorted_targets(other)
    }
}
