use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use rusty_smithy_ast::{Document, Shape};

use crate::{
    Declaration, Declarations, Diagnostic, DiagnosticKind as Kind, Emit, Model, ResolvedShape,
    Scope, ShapeId, SourceRange, aggregate::Origin, is_prelude_id, mixins::Parents, namespace,
    prelude, shapes,
};

#[derive(Default)]
pub(super) struct Index<'a> {
    /// First binding for lookup, including forward references.
    pub declarations: Declarations<'a>,
    /// Candidates by document, in source order, for file-local resolution.
    pub candidates: Vec<Vec<&'a Shape>>,
    pub roots: Spellings<'a>,
}

pub(super) type Spellings<'a> = BTreeMap<String, (String, &'a str, &'a Range<usize>)>;

fn check_case<'a, E>(
    spellings: &mut Spellings<'a>,
    spelling: &str,
    source: &'a str,
    span: &'a Range<usize>,
    absolute: impl Fn(&str) -> String,
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    let (first, file, original) = spellings
        .entry(spelling.to_ascii_lowercase())
        .or_insert_with(|| (spelling.into(), source, span));
    if first != spelling {
        emit(Diagnostic {
            kind: Kind::ShapeIdConflict(absolute(spelling), absolute(first)),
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

pub(super) fn index<'a, E>(
    files: &[(&'a str, &'a Document)],
    emit: &mut Emit<'_, E>,
) -> Result<Index<'a>, E> {
    let mut index = Index::default();
    let mut members = BTreeMap::new();
    let mut generated = BTreeSet::new();
    for &(source, document) in files {
        let namespace = namespace(document);
        let mut local = BTreeMap::new();
        let mut candidates = Vec::new();
        for (shape, marker) in shapes(document) {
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
                    .filter(|_| marker.is_some() || generated.contains(&id))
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
            if marker.is_some() {
                let _ = generated.insert(id.clone());
            }
            let _ = local.insert(&name.value, (source, name));
            let _ = index.declarations.entry(id).or_insert_with(|| Declaration {
                source,
                shape,
                inherited: BTreeMap::new(),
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
    declarations: &Declarations<'a>,
    model: &Model,
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    for (id, source, origin) in ordered {
        match origin {
            Origin::Inline(_, span) => {
                check_case(&mut roots, id, source, span, str::to_owned, emit)?;
            }
            Origin::Named(shape) if !shape.mixins.is_empty() => {
                let mut inherited = Spellings::new();
                for &(file, member) in declarations[id].inherited.values() {
                    let name = &member.name;
                    check_case(
                        &mut inherited,
                        &name.value,
                        file,
                        &name.span,
                        |name| format!("{id}${name}"),
                        emit,
                    )?;
                }
                // An unresolved elision has no local target to collide with a parent.
                let resolved: BTreeSet<_> = model.shapes[id]
                    .members()
                    .iter()
                    .filter(|m| !m.target.is_empty())
                    .map(|m| &m.name)
                    .collect();
                for member in shape.kind.members() {
                    let name = &member.name;
                    if resolved.contains(&name.value)
                        && inherited.contains_key(&name.value.to_ascii_lowercase())
                    {
                        check_case(
                            &mut inherited,
                            &name.value,
                            source,
                            &name.span,
                            |name| format!("{id}${name}"),
                            emit,
                        )?;
                    }
                }
            }
            Origin::Named(_) => {}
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

pub(super) struct Candidate {
    pub id: String,
    pub primary: SourceRange,
    pub definition: ResolvedShape,
    pub parents: Vec<String>,
}

fn unique_parents(parents: &[String]) -> impl Iterator<Item = &String> {
    let mut seen = BTreeSet::new();
    parents.iter().filter(move |&id| seen.insert(id))
}

pub(super) fn check_definitions<E>(
    repeated: Vec<Candidate>,
    model: &Model,
    mixins: &Parents,
    declarations: &Declarations<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    for Candidate {
        id,
        primary,
        mut definition,
        parents,
    } in repeated
    {
        let first = mixins.get(&id).map_or(&[][..], Vec::as_slice);
        // Parent order affects overrides. A repeated parent contributes only once.
        if unique_parents(first).eq(unique_parents(&parents))
            && (parents.is_empty()
                || model
                    .compose(&id, &mut definition, &parents, |_, _| {
                        Kind::IncompatibleShape(id.clone())
                    })
                    .is_ok())
            && model.shapes[&id].is_equivalent(&definition)
        {
            continue;
        }
        let original = &declarations[&id];
        emit(Diagnostic {
            kind: Kind::IncompatibleShape(id),
            primary,
            related: Some(SourceRange::new(original.source, &original.shape.name.span)),
        })?;
    }
    Ok(())
}

impl ResolvedShape {
    fn is_equivalent(&self, other: &Self) -> bool {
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
        let targets: BTreeSet<_> = self
            .members()
            .iter()
            .map(|m| (&m.name, &m.target))
            .collect();
        other
            .members()
            .iter()
            .all(|m| targets.contains(&(&m.name, &m.target)))
    }
}
