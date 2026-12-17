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
pub(super) type Spellings<'a> = CaseIndex<(&'a str, &'a Range<usize>)>;

fn case_conflict<T: Copy>(
    spellings: &mut CaseIndex<T>,
    spelling: &str,
    location: T,
    absolute: impl Fn(&str) -> String,
) -> Option<(Kind, T)> {
    let (first, original) = spellings
        .entry(spelling.to_ascii_lowercase())
        .or_insert_with(|| (spelling.into(), location));
    (first != spelling).then(|| {
        (
            Kind::ShapeIdConflict(absolute(spelling), absolute(first)),
            *original,
        )
    })
}

fn check_case<'a, E>(
    spellings: &mut Spellings<'a>,
    spelling: &str,
    source: &'a str,
    span: &'a Range<usize>,
    absolute: impl Fn(&str) -> String,
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    if let Some((kind, (file, original))) =
        case_conflict(spellings, spelling, (source, span), absolute)
    {
        emit(Diagnostic {
            kind,
            primary: SourceRange::new(source, span),
            related: Some(SourceRange::new(file, original)),
        })?;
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
            if let Some((kind, ())) = case_conflict(&mut roots, id, (), str::to_owned) {
                return Err(kind);
            }
            let mut members = CaseIndex::new();
            for member in shape.members() {
                if let Some((kind, ())) = case_conflict(&mut members, &member.name, (), |name| {
                    format!("{id}${name}")
                }) {
                    return Err(kind);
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
                for member in shape.kind.members() {
                    check_case(
                        spellings,
                        &member.name.value,
                        source,
                        &member.name.span,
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

pub(super) fn check_inherited_cases<'a, E>(
    id: &str,
    source: &'a str,
    shape: &'a Shape,
    definition: &ResolvedShape,
    inherited: &MemberOrigins<'a>,
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    if inherited.is_empty() {
        return Ok(());
    }
    let mut spellings = Spellings::new();
    let absolute = |name: &str| format!("{id}${name}");
    for &(file, member) in inherited.values() {
        let name = &member.name;
        check_case(
            &mut spellings,
            &name.value,
            file,
            &name.span,
            absolute,
            emit,
        )?;
    }
    // An unresolved elision has no local target to collide with a parent.
    let resolved: BTreeSet<_> = definition
        .members()
        .iter()
        .filter(|m| !m.target.is_empty())
        .map(|m| &m.name)
        .collect();
    for member in shape.kind.members() {
        let name = &member.name;
        if resolved.contains(&name.value)
            && spellings.contains_key(&name.value.to_ascii_lowercase())
        {
            check_case(
                &mut spellings,
                &name.value,
                source,
                &name.span,
                absolute,
                emit,
            )?;
        }
    }
    Ok(())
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
}

fn unique_parents(parents: &[String]) -> impl Iterator<Item = &String> {
    let mut seen = BTreeSet::new();
    parents.iter().filter(move |&id| seen.insert(id))
}

pub(super) fn check_definitions<E>(
    repeated: Vec<Candidate<'_>>,
    model: &Model,
    mixins: &Parents,
    declarations: &Declarations<'_>,
    Expansion {
        unavailable,
        failures,
    }: &mut Expansion<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    for Candidate {
        id,
        source,
        shape,
        mut definition,
        parents,
    } in repeated
    {
        // Parent order affects overrides. A repeated parent contributes only once.
        let first = mixins.get(&id).map_or(&[][..], Vec::as_slice);
        let same_parents = unique_parents(first).eq(unique_parents(&parents));
        let composed = if parents.is_empty() {
            true
        } else if !same_parents
            && let Some(position) = mixins::repeated_cycle(&id, &parents, mixins)
        {
            emit(mixins::cycle_diagnostic(
                source,
                shape,
                &parents[position],
                position,
            ))?;
            false
        } else {
            match model.compose(&mut definition, &parents, Some(shape), |_, _, _| {}) {
                Ok(()) => {
                    let inherited = inherited_members(&parents, declarations);
                    check_inherited_cases(&id, source, shape, &definition, &inherited, emit)?;
                    true
                }
                Err((position, cause)) => {
                    let parent = &parents[position];
                    let kind = cause.diagnostic_kind(&id, parent);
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
        // A failed canonical expansion leaves only the local definition in the model.
        if composed
            && same_parents
            && (unavailable.contains(id.as_str()) || model.shapes[&id].is_equivalent(&definition))
        {
            continue;
        }
        let original = &declarations[&id];
        emit(Diagnostic {
            kind: Kind::IncompatibleShape(id),
            primary: SourceRange::new(source, &shape.name.span),
            related: Some(SourceRange::new(original.source, &original.shape.name.span)),
        })?;
    }
    Ok(())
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
