use rusty_smithy_ast::{
    EntityProperty, EntityPropertyKind as Property, Lifecycle, Node, NodeKind, ShapeKind,
    SpannedText,
};

use super::{ParseError, Parser};
use crate::is_valid_identifier;

impl Parser<'_> {
    pub(super) fn parse_entity(&mut self, service: bool) -> Result<(ShapeKind, usize), ParseError> {
        self.skip_whitespace();
        let body = self.parse_node(0, false)?;
        let end = body.span.end;
        let mut properties = Vec::new();
        for (key, value) in object(body)? {
            let span = key.span.start..value.span.end;
            let kind = match key.value.as_str() {
                "operations" => Property::Operations(targets(value)?),
                "resources" => Property::Resources(targets(value)?),
                "version" if service => Property::Version(string(value)?),
                "errors" if service => Property::Errors(targets(value)?),
                "rename" if service => Property::Rename(named_targets(value, true)?),
                "identifiers" if !service => Property::Identifiers(named_targets(value, false)?),
                "properties" if !service => Property::Properties(named_targets(value, false)?),
                "collectionOperations" if !service => {
                    Property::CollectionOperations(targets(value)?)
                }
                name => {
                    let role =
                        Lifecycle::from_keyword(name)
                            .filter(|_| !service)
                            .ok_or(ParseError {
                                span: key.span,
                                message: "unknown service or resource property",
                            })?;
                    Property::Lifecycle(role, target(value)?)
                }
            };
            properties.push(EntityProperty { span, kind });
        }
        Ok((
            if service {
                ShapeKind::Service(properties)
            } else {
                ShapeKind::Resource(properties)
            },
            end,
        ))
    }
}

fn object(node: Node) -> Result<Vec<(SpannedText, Node)>, ParseError> {
    match node.kind {
        NodeKind::Object(entries) => Ok(entries),
        _ => Err(ParseError {
            span: node.span,
            message: "expected entity object",
        }),
    }
}

fn string(node: Node) -> Result<SpannedText, ParseError> {
    match node.kind {
        NodeKind::String(value) => Ok(SpannedText {
            value,
            span: node.span,
        }),
        _ => Err(ParseError {
            span: node.span,
            message: "expected string literal",
        }),
    }
}

fn is_absolute(id: &str) -> bool {
    id.split_once('#').is_some_and(|(ns, name)| {
        ns.split('.').all(is_valid_identifier) && is_valid_identifier(name)
    })
}

fn target(node: Node) -> Result<SpannedText, ParseError> {
    let value = match node.kind {
        NodeKind::ShapeId(id) if !id.contains('$') => id,
        NodeKind::String(id) if is_valid_identifier(&id) || is_absolute(&id) => id,
        _ => {
            return Err(ParseError {
                span: node.span,
                message: "expected root shape ID",
            });
        }
    };
    Ok(SpannedText {
        value,
        span: node.span,
    })
}

fn targets(node: Node) -> Result<Vec<SpannedText>, ParseError> {
    let NodeKind::Array(items) = node.kind else {
        return Err(ParseError {
            span: node.span,
            message: "expected array of shape IDs",
        });
    };
    items.into_iter().map(target).collect()
}

fn named_targets(node: Node, rename: bool) -> Result<Vec<(SpannedText, SpannedText)>, ParseError> {
    object(node)?
        .into_iter()
        .map(|(key, value)| {
            if rename {
                if !is_absolute(&key.value) {
                    return Err(ParseError {
                        span: key.span,
                        message: "expected absolute rename key",
                    });
                }
                let name = string(value)?;
                if !is_valid_identifier(&name.value) {
                    return Err(ParseError {
                        span: name.span,
                        message: "invalid contextual name",
                    });
                }
                Ok((key, name))
            } else {
                if !is_valid_identifier(&key.value) {
                    return Err(ParseError {
                        span: key.span,
                        message: "invalid resource field name",
                    });
                }
                Ok((key, target(value)?))
            }
        })
        .collect()
}
