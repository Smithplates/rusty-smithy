//! Only `with` edges participate in the dependency order, never data targets.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusty_smithy_ast::{EnumKind, is_valid_absolute_root_id};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, MetadataValue as Value,
    Model, ResolvedMember, ResolvedShape, SourceRange, Traits, prelude,
};

pub(super) const MIXIN: &str = "smithy.api#mixin";
pub(super) type Parents<'a> = BTreeMap<&'a str, Vec<Parent<'a>>>;
type InheritedTraits<'a> = BTreeMap<&'a str, &'a Value>;

pub(super) struct Parent<'a> {
    pub(super) id: &'a str,
    position: usize,
}

pub(super) fn unique_parents(raw: &BTreeMap<String, Vec<String>>) -> Parents<'_> {
    raw.iter()
        .map(|(id, parents)| {
            let mut seen = HashSet::new();
            let edges = parents
                .iter()
                .enumerate()
                .filter_map(|(position, parent)| {
                    seen.insert(parent).then_some(Parent {
                        id: parent,
                        position,
                    })
                })
                .collect();
            (id.as_str(), edges)
        })
        .collect()
}

fn order<'a, E>(
    parents: &Parents<'a>,
    mut cycle: impl FnMut(&str, &Parent<'_>) -> Result<(), E>,
) -> Result<Vec<&'a str>, E> {
    let mut complete = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut blocked = BTreeSet::new();
    let mut ordered = Vec::new();
    for &start in parents.keys() {
        if complete.contains(start) {
            continue;
        }
        let mut stack = vec![(start, 0)];
        let _ = visiting.insert(start);
        while let Some((id, next)) = stack.last_mut() {
            if let Some(parent) = parents[*id].get(*next) {
                *next += 1;
                if parents.contains_key(parent.id) && !complete.contains(parent.id) {
                    if visiting.insert(parent.id) {
                        stack.push((parent.id, 0));
                    } else {
                        cycle(id, parent)?;
                        let _ = blocked.insert(*id);
                    }
                }
            } else {
                let _ = visiting.remove(*id);
                let _ = complete.insert(*id);
                if blocked.contains(id) || parents[*id].iter().any(|p| blocked.contains(p.id)) {
                    let _ = blocked.insert(*id);
                } else {
                    ordered.push(*id);
                }
                let _ = stack.pop();
            }
        }
    }
    Ok(ordered)
}

pub(super) fn index<'a, E>(
    parents: &Parents<'a>,
    declarations: &mut Declarations<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<Vec<&'a str>, E> {
    let ordered = order(parents, |id, parent| {
        let declaration = &declarations[id];
        emit(Diagnostic {
            kind: Kind::MixinCycle(parent.id.into()),
            primary: SourceRange::new(
                declaration.source,
                &declaration.shape.mixins[parent.position].span,
            ),
            related: None,
        })
    })?;
    // `apply` and syntactic references can name an inherited member before
    // its traits and target have been resolved.
    for &id in &ordered {
        let mut names = BTreeSet::new();
        for parent in &parents[id] {
            if let Some(base) = declarations.get(parent.id) {
                names.extend(base.inherited.iter().copied());
                names.extend(
                    base.shape
                        .kind
                        .members()
                        .iter()
                        .map(|m| m.name.value.as_str()),
                );
            }
        }
        if let Some(declaration) = declarations.get_mut(id) {
            declaration.inherited = names;
        }
    }
    Ok(ordered)
}

pub(super) fn expand<E>(
    model: &mut Model,
    ordered: &[&str],
    parents: &Parents<'_>,
    exclusions: &HashMap<String, HashSet<String>>,
    declarations: &Declarations<'_>,
    failed_enum_values: &mut HashSet<String>,
    emit: &mut Emit<'_, E>,
) -> Result<HashSet<String>, E> {
    // Cycles are absent from `ordered`; failed parents also leave consumers incomplete.
    let mut incomplete: HashSet<_> = parents.keys().copied().collect();
    for &id in ordered {
        let edges = &parents[id];
        match model.inherit(id, edges, exclusions, failed_enum_values) {
            Ok(true) if edges.iter().all(|parent| !incomplete.contains(parent.id)) => {
                let _ = incomplete.remove(id);
            }
            Ok(_) => {}
            Err((position, kind)) => {
                let declaration = &declarations[id];
                let parent = &edges[position];
                emit(Diagnostic {
                    kind,
                    primary: SourceRange::new(
                        declaration.source,
                        &declaration.shape.mixins[parent.position].span,
                    ),
                    related: declarations
                        .get(parent.id)
                        .map(|d| SourceRange::new(d.source, &d.shape.name.span)),
                })?;
            }
        }
    }
    Ok(incomplete.into_iter().map(str::to_owned).collect())
}

fn local_traits(config: &Value, applied: &Traits) -> Result<HashSet<String>, String> {
    let Value::Object(config) = config else {
        return Err("expected an object".into());
    };
    let Some(local) = config.get("localTraits") else {
        return Ok(HashSet::new());
    };
    let Value::Array(ids) = local else {
        return Err("expected localTraits to be an array".into());
    };
    ids.iter()
        .map(|id| {
            let Value::String(id) = id else {
                return Err("localTraits entries must be strings".into());
            };
            if !is_valid_absolute_root_id(id) {
                return Err(format!(
                    "localTraits entry {id:?} must be an absolute trait ID"
                ));
            }
            if !applied.contains_key(id) {
                return Err(format!(
                    "localTraits entry {id} must be applied directly to the mixin"
                ));
            }
            Ok(id.clone())
        })
        .collect()
}

pub(super) fn is_private_from(traits: Option<&Traits>, target: &str, namespace: &str) -> bool {
    traits.is_some_and(|values| values.contains_key("smithy.api#private"))
        && target.split_once('#').map(|(ns, _)| ns) != Some(namespace)
}

fn check_parent<'a>(
    id: &str,
    keyword: &str,
    parent: &str,
    parent_keyword: &str,
    traits: Option<&'a Traits>,
) -> Result<&'a Traits, Kind> {
    let Some(traits) = traits.filter(|values| values.contains_key(MIXIN)) else {
        return Err(Kind::NotAMixin(parent.into()));
    };
    if parent_keyword != keyword {
        return Err(Kind::MixinKind(parent.into()));
    }
    if is_private_from(Some(traits), parent, namespace(id)) {
        return Err(Kind::PrivateMixin(parent.into()));
    }
    Ok(traits)
}

fn mixin_configurations(
    traits: &BTreeMap<String, Traits>,
) -> impl Iterator<Item = (&str, Result<HashSet<String>, Kind>)> {
    traits.iter().filter_map(|(id, applied)| {
        let config = applied.get(MIXIN)?;
        let local = if id.contains('$') {
            Err("@mixin can only be applied to root shapes".into())
        } else {
            local_traits(config, applied)
        };
        let result = local.map_err(|reason| Kind::InvalidMixinTrait {
            target: id.clone(),
            reason,
        });
        Some((id.as_str(), result))
    })
}

pub(super) fn mixin_exclusions<E>(
    traits: &BTreeMap<String, Traits>,
    mut invalid: impl FnMut(&str, Kind) -> Result<(), E>,
) -> Result<HashMap<String, HashSet<String>>, E> {
    let mut exclusions = HashMap::new();
    for (id, config) in mixin_configurations(traits) {
        match config {
            Ok(local) => {
                drop(exclusions.insert(id.to_owned(), local));
            }
            Err(kind) => invalid(id, kind)?,
        }
    }
    Ok(exclusions)
}

// Operation and data targets depend on effective input, output and error traits.
pub(super) fn inherit_shape_traits(
    traits: &mut BTreeMap<String, Traits>,
    ordered: &[&str],
    parents: &Parents<'_>,
    exclusions: &HashMap<String, HashSet<String>>,
    keyword: impl Fn(&str) -> Option<&'static str>,
) {
    for &id in ordered {
        let Some(local_kind) = keyword(id) else {
            continue;
        };
        let mut inherited = InheritedTraits::new();
        for &Parent { id: parent, .. } in &parents[id] {
            if let Some(local) = exclusions.get(parent)
                && let Some(parent_kind) = keyword(parent)
                && let Ok(values) =
                    check_parent(id, local_kind, parent, parent_kind, traits.get(parent))
            {
                inherited.extend(
                    values
                        .iter()
                        .filter(|(trait_id, _)| *trait_id != MIXIN && !local.contains(*trait_id))
                        .map(|(trait_id, value)| (trait_id.as_str(), value)),
                );
            }
        }
        let inherited = clone_missing_traits(inherited, traits.get(id));
        if !inherited.is_empty() {
            traits.entry(id.into()).or_default().extend(inherited);
        }
    }
}

fn clone_missing_traits(inherited: InheritedTraits<'_>, local: Option<&Traits>) -> Traits {
    inherited
        .into_iter()
        .filter(|(id, _)| !local.is_some_and(|local| local.contains_key(*id)))
        .map(|(id, value)| (id.to_owned(), value.clone()))
        .collect()
}

impl Model {
    /// Validate mixin markers without expanding the model.
    ///
    /// # Errors
    /// Returns the first member marker or invalid configuration.
    pub fn validate_mixin_traits(&self) -> Result<(), Kind> {
        mixin_configurations(&self.traits).try_for_each(|(_, config)| config.map(drop))
    }

    /// Expand the ordered mixin relationships of a decoded JSON AST.
    /// Leave the model unchanged on error.
    ///
    /// # Errors
    /// Returns the first cycle, invalid trait, missing definition, incompatible
    /// mixin, member conflict or inaccessible mixin, member target or operation error.
    pub fn expand_mixins(&mut self, parents: &BTreeMap<String, Vec<String>>) -> Result<(), Kind> {
        let parents = unique_parents(parents);
        let ordered = order(&parents, |_, parent| {
            Err(Kind::MixinCycle(parent.id.into()))
        })?;
        let exclusions = mixin_exclusions(&self.traits, |_, kind| Err(kind))?;
        let mut failed_enum_values = HashSet::new();
        if !parents.is_empty() {
            let mut staged = Self {
                shapes: self.shapes.clone(),
                traits: self.traits.clone(),
                metadata: BTreeMap::new(),
            };
            inherit_shape_traits(&mut staged.traits, &ordered, &parents, &exclusions, |id| {
                staged.shapes.get(id).map(ResolvedShape::keyword)
            });
            for id in ordered {
                let _ = staged
                    .inherit(id, &parents[id], &exclusions, &mut failed_enum_values)
                    .map_err(|(_, kind)| kind)?;
            }
            self.shapes = staged.shapes;
            self.traits = staged.traits;
        }
        self.infer_enum_values(&failed_enum_values, &HashSet::new());
        Ok(())
    }

    fn check_inherited_target(&self, id: &str, field: &ResolvedMember) -> Result<(), Kind> {
        let target = &field.target;
        let namespace = namespace(id);
        if self.is_target_private_from(target, namespace)
            || (prelude::is_member_target_from(target, "smithy.api")
                && !prelude::is_member_target_from(target, namespace))
        {
            return Err(Kind::PrivateInheritedTarget {
                member: format!("{id}${}", field.name),
                target: target.clone(),
            });
        }
        Ok(())
    }

    fn merge_member_target(
        &self,
        id: &str,
        first: &mut ResolvedMember,
        next: &ResolvedMember,
    ) -> Result<bool, Kind> {
        // Rejected spellings provide no target, but still reserve member order.
        if next.target.is_empty() {
            return Ok(false);
        }
        if first.target.is_empty() {
            self.check_inherited_target(id, next)?;
            first.target.clone_from(&next.target);
            return Ok(true);
        }
        if first.target != next.target {
            return Err(Kind::MixinConflict(format!("{id}${}", next.name)));
        }
        Ok(false)
    }

    /// Whether a user shape's effective `@private` excludes this namespace.
    #[must_use]
    pub fn is_target_private_from(&self, target: &str, namespace: &str) -> bool {
        is_private_from(self.traits.get(target), target, namespace)
    }

    fn inherit_operation_errors<'a>(
        &self,
        operation: &str,
        parent_errors: &'a [String],
        seen: &mut HashSet<&'a str>,
        errors: &mut Vec<String>,
    ) -> Result<(), Kind> {
        for target in parent_errors {
            if !seen.insert(target.as_str()) {
                continue;
            }
            if self.is_target_private_from(target, namespace(operation)) {
                return Err(Kind::PrivateInheritedOperationError {
                    operation: operation.into(),
                    target: target.clone(),
                });
            }
            errors.push(target.clone());
        }
        Ok(())
    }

    fn inherit(
        &mut self,
        id: &str,
        parents: &[Parent<'_>],
        exclusions: &HashMap<String, HashSet<String>>,
        failed_enum_values: &mut HashSet<String>,
    ) -> Result<bool, (usize, Kind)> {
        let local = self
            .shapes
            .get(id)
            .ok_or_else(|| (0, Kind::UnknownTarget(id.into())))?;
        let mut member_traits = BTreeMap::<String, InheritedTraits<'_>>::new();
        let mut fields = Vec::<ResolvedMember>::new();
        let mut errors = Vec::new();
        let mut seen_errors = HashSet::new();
        let mut inherited_failed_values = HashSet::new();
        let mut slots = HashMap::<&str, (usize, usize)>::new();
        let mut complete = true;
        for (position, &Parent { id: parent, .. }) in parents.iter().enumerate() {
            let Some(base) = self.shapes.get(parent) else {
                return Err((position, Kind::UnknownTarget(parent.into())));
            };
            let traits = self.traits.get(parent);
            if traits.is_some_and(|traits| traits.contains_key(MIXIN))
                && !exclusions.contains_key(parent)
            {
                // The invalid marker has already been reported at its application.
                complete = false;
                continue;
            }
            let _ = check_parent(id, local.keyword(), parent, base.keyword(), traits)
                .map_err(|kind| (position, kind))?;
            if let ResolvedShape::Operation(operation) = base {
                self.inherit_operation_errors(id, &operation.errors, &mut seen_errors, &mut errors)
                    .map_err(|kind| (position, kind))?;
            }
            for field in base.members() {
                if let Some((slot, origin)) = slots.get_mut(field.name.as_str()) {
                    if self
                        .merge_member_target(id, &mut fields[*slot], field)
                        .map_err(|kind| (position, kind))?
                    {
                        *origin = position;
                    }
                } else {
                    self.check_inherited_target(id, field)
                        .map_err(|kind| (position, kind))?;
                    let _ = slots.insert(&field.name, (fields.len(), position));
                    fields.push(field.clone());
                }
                let parent_member = format!("{parent}${}", field.name);
                let values = self.traits.get(&parent_member);
                if values.is_some() || matches!(base, ResolvedShape::Enum(..)) {
                    merge_member_traits(
                        format!("{id}${}", field.name),
                        base,
                        values,
                        failed_enum_values.contains(&parent_member),
                        &mut member_traits,
                        &mut inherited_failed_values,
                    );
                }
            }
        }
        for field in local.members() {
            if let Some(&(slot, position)) = slots.get(field.name.as_str()) {
                let _ = self
                    .merge_member_target(id, &mut fields[slot], field)
                    .map_err(|kind| (position, kind))?;
            } else {
                fields.push(field.clone());
            }
        }
        if let Some(ResolvedShape::Operation(operation)) = self.shapes.get_mut(id) {
            errors.append(&mut operation.errors);
            operation.set_errors(errors);
        } else if let Some(
            ResolvedShape::Structure(members)
            | ResolvedShape::Enum(_, members)
            | ResolvedShape::List(members)
            | ResolvedShape::Map(members)
            | ResolvedShape::Union(members),
        ) = self.shapes.get_mut(id)
        {
            *members = fields;
        }
        // A successfully resolved local value takes precedence over a failed parent.
        failed_enum_values.extend(
            inherited_failed_values
                .into_iter()
                .filter(|target| !crate::has_trait(&self.traits, target, ENUM_VALUE)),
        );
        let member_traits: Vec<_> = member_traits
            .into_iter()
            .map(|(target, inherited)| {
                let traits = clone_missing_traits(inherited, self.traits.get(&target));
                (target, traits)
            })
            .collect();
        for (target, traits) in member_traits {
            self.traits.entry(target).or_default().extend(traits);
        }
        Ok(complete)
    }
}

fn merge_member_traits<'a>(
    target: String,
    base: &ResolvedShape,
    values: Option<&'a Traits>,
    failed: bool,
    inherited: &mut BTreeMap<String, InheritedTraits<'a>>,
    inherited_failed_values: &mut HashSet<String>,
) {
    if let ResolvedShape::Enum(kind, _) = base {
        let has_explicit = values.is_some_and(|traits| traits.contains_key(ENUM_VALUE));
        // Later failed or implicit values supersede an earlier explicit value.
        if (failed || (*kind == EnumKind::String && !has_explicit))
            && let Some(previous) = inherited.get_mut(&target)
        {
            let _ = previous.remove(ENUM_VALUE);
        }
        if failed {
            let _ = inherited_failed_values.insert(target.clone());
        } else if has_explicit || *kind == EnumKind::String {
            let _ = inherited_failed_values.remove(&target);
        }
    }
    if let Some(values) = values.filter(|values| values.len() > 1 || !values.contains_key(MIXIN)) {
        inherited.entry(target).or_default().extend(
            values
                .iter()
                .filter(|(id, _)| *id != MIXIN && !(failed && *id == ENUM_VALUE))
                .map(|(id, value)| (id.as_str(), value)),
        );
    }
}

fn namespace(id: &str) -> &str {
    id.split_once('#').map_or("", |(namespace, _)| namespace)
}
