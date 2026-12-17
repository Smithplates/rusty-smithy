use std::collections::{BTreeMap, BTreeSet, HashMap};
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
    pub member_cases: BTreeMap<String, MemberCases<'a>>,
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
    conflict: impl Fn(&str, &str) -> Kind,
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    let location = (source, span);
    if let Some((first, original)) = case_conflict(spellings, spelling, location) {
        emit(case_diagnostic(
            conflict(spelling, first),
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
            shape.validate_member_identities(id)?;
        }
        Ok(())
    }
}

pub(super) fn index<'a, E>(
    files: &[(&'a str, &'a Document)],
    emit: &mut Emit<'_, E>,
) -> Result<Index<'a>, E> {
    let mut index = Index::default();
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
                |a, b| Kind::ShapeIdConflict(a.into(), b.into()),
                emit,
            )?;
            if !shape.kind.members().is_empty() {
                let cases = index.member_cases.entry(id.clone()).or_default();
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
                    cases.check(&id, source, name, false, emit)?;
                }
            }
            let _ = local.insert(&name.value, (source, name));
            let _ = index.declarations.entry(id).or_insert_with(|| Declaration {
                source,
                shape,
                inherited: BTreeMap::new(),
                generated_by,
                failed_member_targets: HashMap::new(),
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
            check_case(
                &mut roots,
                id,
                source,
                span,
                |a, b| Kind::ShapeIdConflict(a.into(), b.into()),
                emit,
            )?;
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
    fn check_inherited<E>(
        &mut self,
        id: &str,
        definition: &ResolvedShape,
        inherited: &MemberOrigins<'a>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        for &(file, member) in definition
            .members()
            .iter()
            .filter_map(|field| inherited.get(field.name.as_str()))
        {
            self.check(id, file, &member.name, true, emit)?;
        }
        Ok(())
    }

    fn check<E>(
        &mut self,
        id: &str,
        file: &'a str,
        name: &'a rusty_smithy_ast::SpannedText,
        is_inherited: bool,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let location = (file, &name.span);
        if let Some((first, (original, first_inherited))) =
            case_conflict(&mut self.spellings, &name.value, (location, is_inherited))
            && self.reported.insert(&name.value)
        {
            let (mut later, mut earlier) = ((name.value.as_str(), location), (first, original));
            if is_inherited && !first_inherited {
                std::mem::swap(&mut later, &mut earlier);
            }
            emit(case_diagnostic(
                Kind::MemberCaseConflict(
                    format!("{id}${}", later.0),
                    format!("{id}${}", earlier.0),
                ),
                later.1,
                earlier.1,
            ))?;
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
    pub failed: HashMap<&'a str, Option<String>>,
}

fn unique_parents(parents: &[String]) -> impl Iterator<Item = &String> {
    mixins::distinct_parents(parents).map(|(_, parent)| parent)
}

fn replacements<'a>(
    file: Vec<Candidate<'a>>,
    mixins: &Parents,
    mut cycles: mixins::Cycles,
) -> impl Iterator<Item = (Candidate<'a>, bool, BTreeSet<usize>)> {
    // Replace all changed edges from one document together, including removals.
    let same: Vec<_> = file
        .iter()
        .map(|c| {
            let first = mixins.get(&c.id).map_or(&[][..], Vec::as_slice);
            unique_parents(first).eq(unique_parents(&c.parents))
        })
        .collect();
    let changed = file
        .iter()
        .zip(&same)
        .filter(|(_, same)| !**same)
        .map(|(c, _)| (c.id.as_str(), c.parents.as_slice()))
        .collect();
    for (id, positions) in mixins::repeated_cycles(&changed, mixins) {
        cycles.entry(id).or_default().extend(positions);
    }
    file.into_iter().zip(same).map(move |(candidate, same)| {
        let positions = cycles.remove(&candidate.id).unwrap_or_default();
        (candidate, same, positions)
    })
}

pub(super) fn check_definitions<'a, E>(
    repeated: Vec<Vec<Candidate<'a>>>,
    model: &mut Model,
    mixins: &Parents,
    mut expansion: Expansion<'_>,
    declarations: &Declarations<'a>,
    mut member_cases: BTreeMap<String, MemberCases<'a>>,
    emit: &mut Emit<'_, E>,
) -> Result<Vec<Vec<Candidate<'a>>>, E> {
    let mut entity_graphs = Vec::new();
    for id in mixins.keys() {
        let original = &declarations[id];
        member_cases
            .entry(id.clone())
            .or_default()
            .check_inherited(id, &model.shapes[id], &original.inherited, emit)?;
    }
    let cycles = mixins::cross_file_cycles(&repeated, mixins);
    for (file, cycles) in repeated.into_iter().zip(cycles) {
        let mut changes = Vec::new();
        for (mut candidate, same_parents, cycles) in replacements(file, mixins, cycles) {
            candidate
                .entity_locations
                .check_candidate(&candidate, model, declarations, emit)?;
            let Candidate {
                id,
                source,
                shape,
                parents,
                ..
            } = &candidate;
            let original = &declarations[id];
            // Java emits the last compatible declaration's local bindings.
            let local = model
                .introduced_bindings
                .contains_key(id)
                .then(|| candidate.definition.clone());
            let composed = if parents.is_empty() {
                true
            } else if !cycles.is_empty() {
                for position in cycles {
                    emit(mixins::cycle_diagnostic(
                        source,
                        shape,
                        &parents[position],
                        position,
                    ))?;
                }
                false
            } else {
                expansion.compose_candidate(&mut candidate, model, declarations, emit)?
            };
            let Candidate {
                id,
                source,
                shape,
                definition,
                parents,
                ..
            } = &candidate;
            if composed {
                let inherited = inherited_members(parents, declarations);
                if !same_parents {
                    let canonical = model.shapes[id].members();
                    model.check_effective_target_visibility(
                        id,
                        (source, shape),
                        definition
                            .members()
                            .iter()
                            .filter(|field| !canonical.contains(field)),
                        (&inherited, &candidate.failed),
                        declarations,
                        emit,
                    )?;
                }
                member_cases
                    .entry(id.clone())
                    .or_default()
                    .check_inherited(id, definition, &inherited, emit)?;
            }
            // Compare effective definitions only when all canonical parents were available.
            if !composed
                || !same_parents
                || expansion.conflicts.contains(id.as_str())
                || ((parents.is_empty() || expansion.available.contains(id.as_str()))
                    && !model.shapes[id].is_equivalent(definition))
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
                changes.push(candidate);
            }
        }
        if !changes.is_empty() {
            entity_graphs.push(changes);
        }
    }
    Ok(entity_graphs)
}

impl ResolvedShape {
    pub(super) fn validate_member_identities(&self, id: &str) -> Result<(), Kind> {
        let mut members = CaseIndex::new();
        for member in self.members() {
            if let Some((first, ())) = case_conflict(&mut members, &member.name, ()) {
                return Err(Kind::MemberCaseConflict(
                    format!("{id}${}", member.name),
                    format!("{id}${first}"),
                ));
            }
        }
        Ok(())
    }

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

        if let (Self::Service(left), Self::Service(right)) = (self, other)
            && left.version.as_deref().unwrap_or_default()
                == right.version.as_deref().unwrap_or_default()
        {
            return !self.changes_entity_graph(other);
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
