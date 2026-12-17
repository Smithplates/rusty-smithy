use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, Model, ResolvedShape, SourceRange,
    entity, mixins, namespace, operation, top_level_shapes,
};
use rusty_smithy_ast::{Document, Shape};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::convert::Infallible;

pub(super) type Index<'a> = (Declarations<'a>, HashMap<String, String>);
pub(super) type EntityChecks<'a> = (&'a mut BTreeSet<String>, &'a mut Vec<Diagnostic>);

// A witness loses inherited edges before service traversal. Propagate only
// omissions in this witness, in parent-first expansion order.
pub(super) fn propagate_omissions(
    checks: &mut Option<EntityChecks<'_>>,
    order: &[&str],
    parents: &mixins::Parents<'_>,
) {
    let Some((incomplete, _)) = checks else {
        return;
    };
    if incomplete.is_empty() {
        return;
    }
    for &id in order {
        if parents[id].iter().any(|p| incomplete.contains(p.id)) {
            let _ = incomplete.insert(id.to_owned());
        }
    }
}

#[derive(Default)]
struct Graph {
    incomplete: BTreeSet<String>,
    early: Vec<Diagnostic>,
    late: Vec<Diagnostic>,
}

impl Graph {
    fn collect<'a>(
        &mut self,
        files: &[(&'a str, &'a Document)],
        index: Index<'a>,
        blocked: bool,
        mut local: impl FnMut(Diagnostic),
    ) -> Model {
        let mut entities = Vec::new();
        let checks = (&mut self.incomplete, &mut entities);
        let Ok(model) = crate::assemble_pass(files, index, Some(checks), blocked, &mut |d| {
            match d.kind {
                Kind::MixinCycle(_) | Kind::ReusedOperationIo(_) => self.early.push(d),
                Kind::MissingIndex(_) | Kind::DuplicateIndex(..) | Kind::IndexGap(..) => {
                    self.late.push(d);
                }
                _ => local(d),
            }
            Ok::<_, Infallible>(())
        });
        self.late.extend(entities);
        model
    }
}

pub(super) fn validate<'a, E>(
    files: &[(&'a str, &'a Document)],
    index: Index<'a>,
    blocked: bool,
    emit: &mut Emit<'_, E>,
) -> Result<Model, E> {
    let mut local = Vec::new();
    let mut graph = Graph::default();
    let model = graph.collect(files, index, blocked, |d| local.push(d));
    let conflicts: BTreeSet<_> = local
        .iter()
        .filter_map(|d| match &d.kind {
            Kind::IncompatibleShape(id) => Some(id.as_str()),
            _ => None,
        })
        .collect();
    if !conflicts.is_empty() {
        graph = witnesses(files, &conflicts);
    }
    for diagnostic in graph.early.into_iter().chain(local).chain(graph.late) {
        emit(diagnostic)?;
    }
    Ok(model)
}

const MAX_WITNESSES: usize = 8;

// Each document claims every contested ID it declares, even if its
// declaration was first, identical to the first, or has no outgoing edges.
fn witnesses(files: &[(&str, &Document)], conflicts: &BTreeSet<&str>) -> Graph {
    let (claims, layers): (Vec<Vec<_>>, Vec<BTreeSet<_>>) = files
        .iter()
        .map(|&(_, doc)| {
            let ns = namespace(doc);
            top_level_shapes(doc)
                .flat_map(operation::definitions)
                .filter_map(|(shape, _)| {
                    conflicts
                        .get(format!("{ns}#{}", shape.name.value).as_str())
                        .map(|&id| (id, shape.kind.keyword()))
                })
                .unzip()
        })
        .unzip();
    let mut covered = vec![false; files.len()];
    let mut results = Graph::default();
    let mut reported = HashSet::new();
    for _ in 0..MAX_WITNESSES {
        let mut selected = vec![false; files.len()];
        let mut taken = BTreeSet::new();
        // Prefer uncovered documents, then fill in compatible earlier choices.
        for previous in [false, true] {
            for (file, ids) in claims.iter().enumerate() {
                if covered[file] == previous && ids.iter().all(|id| !taken.contains(id)) {
                    selected[file] = true;
                    taken.extend(ids.iter().copied());
                }
            }
        }
        // Stable layers (e.g. a service above alternative resources) remain
        // available. Within a contested layer take the whole file, including
        // unique owners that could otherwise supply a phantom back edge.
        let include = |file: usize, shape: &Shape| {
            selected[file] || !layers[file].contains(shape.kind.keyword())
        };
        let mut folded = HashMap::new();
        let Ok(mut declarations) =
            crate::index_declarations(files, &mut folded, &mut |_| Ok::<_, Infallible>(()));
        let mut graph = Graph::default();
        declarations.retain(|id, d| {
            let generated = d.io_owner.is_some();
            let retained = d.select(files, |file, shape| {
                include(file, shape)
                    && (!generated || selected[file] || !layers[file].contains("operation"))
            });
            if !retained {
                let _ = graph.incomplete.insert(id.clone());
            }
            retained
        });
        folded.retain(|_, id| declarations.contains_key(id));
        drop(graph.collect(files, (declarations, folded), true, |_| {}));
        let mut fresh = HashSet::new();
        for (source, target) in [
            (graph.early, &mut results.early),
            (graph.late, &mut results.late),
        ] {
            for d in source {
                if !reported.contains(&d.kind) {
                    let _ = fresh.insert(d.kind.clone());
                    target.push(d);
                }
            }
        }
        reported.extend(fresh);
        for (seen, chosen) in covered.iter_mut().zip(selected) {
            *seen |= chosen;
        }
        if covered.iter().all(|&seen| seen) {
            break;
        }
    }
    results
}

pub(super) struct Candidate<'a> {
    pub id: String,
    pub source: &'a str,
    pub shape: &'a Shape,
    pub definition: ResolvedShape,
    pub parents: Vec<String>,
    pub locations: entity::Locations,
}

pub(super) fn compare(
    candidates: Vec<Candidate<'_>>,
    model: &mut Model,
    parents: &mixins::Parents<'_>,
    expansion: &mut mixins::Expansion<'_>,
    composition: &mixins::Composition<'_, '_>,
    rejected: &HashSet<String>,
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    let mut cases = HashMap::new();
    let declarations = composition.declarations;
    for Candidate {
        id,
        source,
        shape,
        mut definition,
        parents: raw,
        locations,
    } in candidates
    {
        let first = &declarations[&id];
        let edges = mixins::distinct(&raw);
        let same_parents = parents
            .get(id.as_str())
            .into_iter()
            .flatten()
            .map(|p| p.id)
            .eq(edges.iter().map(|p| p.id));
        let mut incompatible = !same_parents || expansion.failures.incompatible.contains(&id);
        let local = model
            .introduced_bindings
            .contains_key(&id)
            .then(|| definition.clone());
        let mut origins = HashMap::new();
        if !edges.is_empty() {
            // Expand only this declaration against the settled parent definitions.
            let mut local_rejected = HashSet::new();
            std::mem::swap(
                model.shapes.get_mut(&id).expect("indexed shape"),
                &mut definition,
            );
            let (inheritance, _) = composition.compose(
                model,
                &id,
                &edges,
                (source, shape),
                &mut local_rejected,
                (&mut findings, &mut expansion.failures),
            );
            std::mem::swap(
                model.shapes.get_mut(&id).expect("indexed shape"),
                &mut definition,
            );
            incompatible |= inheritance.has_conflict;
            origins = inheritance.member_origins(model, declarations, &expansion.origins, rejected);
        }
        let canonical = &model.shapes[&id];
        if incompatible || !canonical.is_equivalent(&definition) {
            let names = cases.entry(id.clone()).or_insert_with(|| {
                let mut names = HashMap::new();
                for field in canonical.members() {
                    let name = &field.name;
                    let _ = crate::aggregate::earlier_spelling(&mut names, name, || {
                        (
                            name.clone(),
                            expansion.target_range(&format!("{id}${name}"), declarations, rejected),
                        )
                    });
                }
                names
            });
            check_cases(
                &id,
                names,
                &definition,
                (source, shape),
                &origins,
                &mut findings,
            );
            findings.push(Diagnostic {
                kind: Kind::IncompatibleShape(id.clone()),
                primary: SourceRange::new(source, &shape.name.span),
                related: Some(first.name_range()),
            });
        } else if let Some(mut local) = local {
            // Keep the last declaration's explicit bindings, but replay them
            // in the first effective order when equivalent error sets differ.
            if canonical != &definition
                && let (ResolvedShape::Operation(first), ResolvedShape::Operation(last)) =
                    (canonical, &mut local)
            {
                let explicit: HashSet<_> = std::mem::take(&mut last.errors).into_iter().collect();
                last.errors = first
                    .errors
                    .iter()
                    .filter(|id| explicit.contains(*id))
                    .cloned()
                    .collect();
            }
            drop(model.introduced_bindings.insert(id.clone(), local));
        }
        let Ok(()) = locations.check(
            declarations,
            |report| model.check_candidate(&id, &definition, declarations, report),
            &mut |d| {
                findings.push(d);
                Ok::<_, Infallible>(())
            },
        );
    }
    findings
}

fn check_cases(
    id: &str,
    names: &mut HashMap<String, (String, SourceRange)>,
    definition: &ResolvedShape,
    (source, shape): (&str, &Shape),
    origins: &HashMap<&str, (&str, &std::ops::Range<usize>)>,
    findings: &mut Vec<Diagnostic>,
) {
    let locals: HashMap<_, _> = shape
        .kind
        .members()
        .iter()
        .map(|m| (m.name.value.as_str(), &m.name.span))
        .collect();
    let location = |name: &str| {
        locals
            .get(name)
            .map(|span| SourceRange::new(source, span))
            .or_else(|| {
                origins
                    .get(name)
                    .map(|&(file, span)| SourceRange::new(file, span))
            })
    };
    for field in definition.members() {
        let name = &field.name;
        let here = || location(name).unwrap_or_else(|| SourceRange::new(source, &shape.name.span));
        if let Some((previous, prior)) =
            crate::aggregate::earlier_spelling(names, name, || (name.clone(), here()))
            && previous != name
        {
            let mut later = (name, here());
            let mut earlier = (previous, prior.clone());
            if origins.contains_key(name.as_str()) && !origins.contains_key(previous.as_str()) {
                std::mem::swap(&mut earlier, &mut later);
            }
            findings.push(Diagnostic {
                kind: Kind::MemberCaseConflict(
                    format!("{id}${}", later.0),
                    format!("{id}${}", earlier.0),
                ),
                primary: later.1,
                related: Some(earlier.1),
            });
        }
    }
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
        // Compare without reordering the first declaration's vectors.
        if let (Self::Operation(left), Self::Operation(right)) = (self, other) {
            return left.input == right.input
                && left.output == right.output
                && left.errors.iter().collect::<BTreeSet<_>>()
                    == right.errors.iter().collect::<BTreeSet<_>>();
        }
        if self.keyword() != other.keyword()
            || self.members().is_empty()
            || self.members().len() != other.members().len()
        {
            return false;
        }
        sorted_targets(self) == sorted_targets(other)
    }
}
