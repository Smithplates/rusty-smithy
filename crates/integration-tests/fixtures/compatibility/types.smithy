$version: "2.0"
namespace example.types

/// Café labels
@length(min: 1)
string Label

resource Query {
    identifiers: {query: Label}
}
