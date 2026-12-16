$version: "2.0"
namespace example

@documentation("A record")
structure Record {
    value: types#Text
    @documentation("Count")
    count: smithy.api#Integer
}
