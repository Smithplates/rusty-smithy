use std::collections::BTreeMap;

use crate::{EntityRef, Model, ResolvedShape, Traits, UNIT, prelude};

pub(super) struct Vertex<'a> {
    pub id: String,
    pub kind: &'static str,
    pub traits: &'a Traits,
    pub version: Option<&'a str>,
    pub unresolved_member: bool,
    forward: Vec<(&'static str, usize)>,
    reverse: Vec<(&'static str, usize)>,
}

impl Vertex<'_> {
    pub(super) fn neighbors<'a>(
        &'a self,
        reverse: bool,
        labels: &'a [&str],
    ) -> impl Iterator<Item = usize> + 'a {
        let edges = if reverse {
            &self.reverse
        } else {
            &self.forward
        };
        let instance = self.kind == "resource" && labels.contains(&"instanceOperation");
        // Java's deprecated bound selector follows incoming resource
        // bindings in both directions, never ordinary operation bindings.
        let owners = (self.kind == "resource" && labels.contains(&"bound"))
            .then_some(&self.reverse)
            .into_iter()
            .flatten()
            .filter(|(label, _)| *label == "resource");
        edges
            .iter()
            .filter(move |(label, _)| {
                if labels.is_empty() {
                    *label != "trait"
                } else {
                    labels.contains(label)
                        || (instance
                            && matches!(*label, "operation" | "read" | "update" | "delete" | "put"))
                }
            })
            .chain(owners)
            .map(|&(_, index)| index)
    }
}

#[derive(Default)]
pub(super) struct Graph<'a> {
    pub nodes: Vec<Vertex<'a>>,
    pub ids: BTreeMap<String, usize>,
}

impl<'a> Graph<'a> {
    pub(super) fn new(model: &'a Model) -> Self {
        let mut graph = Self::default();
        for shape in prelude::SHAPES {
            let id = format!("smithy.api#{}", shape.name);
            graph.add(&id, shape.kind, model);
            for member in shape.members {
                graph.add(&format!("{id}${}", member.name), "member", model);
            }
        }
        for (id, shape) in &model.shapes {
            graph.add(id, shape.keyword(), model);
            for member in shape.members() {
                graph.add(&format!("{id}${}", member.name), "member", model);
            }
        }
        for shape in prelude::SHAPES {
            let id = format!("smithy.api#{}", shape.name);
            for member in shape.members {
                let target = (!matches!(shape.kind, "enum" | "intEnum")).then_some(member.target);
                graph.member(&id, member.name, target);
            }
        }
        for (id, shape) in &model.shapes {
            graph.connect(id, shape);
        }
        for index in 0..graph.nodes.len() {
            let traits = graph.nodes[index].traits;
            for id in traits.keys() {
                graph.edge(index, "trait", id);
            }
        }
        graph
    }

    fn add(&mut self, id: &str, kind: &'static str, model: &'a Model) {
        let _ = self.ids.insert(id.to_owned(), self.nodes.len());
        self.nodes.push(Vertex {
            id: id.to_owned(),
            kind,
            traits: model.schema_traits(id),
            version: None,
            unresolved_member: false,
            forward: Vec::new(),
            reverse: Vec::new(),
        });
    }

    fn edge(&mut self, source: usize, label: &'static str, target: &str) {
        if let Some(&dest) = self.ids.get(target) {
            self.nodes[source].forward.push((label, dest));
            self.nodes[dest].reverse.push((label, source));
        }
    }

    fn member(&mut self, root: &str, name: &str, target: Option<&str>) {
        let member = format!("{root}${name}");
        self.edge(self.ids[root], "member", &member);
        if let Some(target) = target {
            let index = self.ids[&member];
            self.edge(index, "", target);
            self.nodes[index].unresolved_member = self.nodes[index].forward.is_empty();
        }
    }

    fn connect(&mut self, id: &str, shape: &'a ResolvedShape) {
        let source = self.ids[id];
        if let Some(entity) = shape.entity() {
            if let EntityRef::Service(service) = entity {
                self.nodes[source].version = Some(service.version.as_deref().unwrap_or_default());
            }
            for (property, target) in entity.relationships() {
                let label = match property {
                    "errors" => "error",
                    "operations" => "operation",
                    "resources" => "resource",
                    "identifiers" => "identifier",
                    "properties" => "property",
                    "collectionOperations" => "collectionOperation",
                    lifecycle => lifecycle,
                };
                self.edge(source, label, target);
            }
            return;
        }
        match shape {
            ResolvedShape::Operation(op) => {
                for (label, target) in [("input", &op.input), ("output", &op.output)] {
                    if target != UNIT {
                        self.edge(source, label, target);
                    }
                }
                for error in &op.errors {
                    self.edge(source, "error", error);
                }
            }
            _ => {
                for member in shape.members() {
                    let target = (!matches!(shape, ResolvedShape::Enum(..)))
                        .then_some(member.target.as_str());
                    self.member(id, &member.name, target);
                }
            }
        }
    }
}
