use std::collections::BTreeMap;

use crate::{Model, ResolvedShape, Traits, UNIT, prelude};

pub(super) struct Vertex<'a> {
    pub id: String,
    pub kind: &'static str,
    pub traits: &'a Traits,
    pub version: Option<&'a str>,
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
        edges
            .iter()
            .filter(move |(label, _)| {
                if labels.is_empty() {
                    *label != "trait"
                } else {
                    labels.contains(label)
                }
            })
            .map(|&(_, index)| index)
    }
}

#[derive(Default)]
pub(super) struct Graph<'a> {
    pub nodes: Vec<Vertex<'a>>,
    pub ids: BTreeMap<String, usize>,
}

impl<'a> Graph<'a> {
    pub(super) fn new(model: &'a Model, replacement: Option<(&str, &str)>) -> Self {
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
                graph.member(&id, member.name, member.target);
            }
        }
        for (id, shape) in &model.shapes {
            graph.connect(id, shape, replacement);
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

    fn member(&mut self, root: &str, name: &str, target: &str) {
        let member = format!("{root}${name}");
        self.edge(self.ids[root], "member", &member);
        self.edge(self.ids[&member], "", target);
    }

    fn connect(&mut self, id: &str, shape: &'a ResolvedShape, replacement: Option<(&str, &str)>) {
        let source = self.ids[id];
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
            ResolvedShape::Service(service) => {
                self.nodes[source].version = service.version.as_deref();
                let operation = replacement
                    .filter(|(owner, _)| *owner == id)
                    .map(|(_, op)| op);
                for target in &service.operations {
                    self.edge(source, "operation", operation.unwrap_or(target));
                }
                for (label, targets) in
                    [("resource", &service.resources), ("error", &service.errors)]
                {
                    for target in targets {
                        self.edge(source, label, target);
                    }
                }
            }
            ResolvedShape::Resource(resource) => {
                for (label, targets) in [
                    ("identifier", &resource.identifiers),
                    ("property", &resource.properties),
                ] {
                    for target in targets.values() {
                        self.edge(source, label, target);
                    }
                }
                for target in &resource.resources {
                    self.edge(source, "resource", target);
                }
                for target in &resource.operations {
                    self.edge(source, "operation", target);
                }
                for target in &resource.collection_operations {
                    self.edge(source, "collectionOperation", target);
                }
                for (role, target) in &resource.lifecycle {
                    self.edge(source, role.keyword(), target);
                }
            }
            _ => {
                for member in shape.members() {
                    self.member(id, &member.name, &member.target);
                }
            }
        }
    }
}
