$version: "2.0"
namespace benchmark.example

use aws.protocols#restJson1

@restJson1
service Catalog {
    version: "2026-01-01"
    operations: [GetItem]
}

@readonly
@http(method: "GET", uri: "/items/{id}", code: 200)
operation GetItem {
    input: GetItemInput
    output: GetItemOutput
}

@input
structure GetItemInput {
    @required
    @httpLabel
    id: String
}

@output
structure GetItemOutput {
    @required
    name: String
    note: String
}
