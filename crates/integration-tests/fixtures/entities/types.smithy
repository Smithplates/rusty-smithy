$version: "2.0"
namespace example.data

resource Catalog {
    resources: [Item]
}

resource Item {
    identifiers: { itemId: String }
    properties: { title: String }
    read: GetItem
    collectionOperations: [Search]
}

@readonly
operation GetItem {
    input := {
        @required
        itemId: String
    }
    output: Result
    errors: [example.api#Unavailable]
}

structure Result {
    title: String
}

operation Search {}
