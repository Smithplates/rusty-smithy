$version: "2.1"

namespace example.data

use example.api#Unavailable

resource Catalog {
    resources: [
        Item
    ]
}

@readonly
operation GetItem {
    input := {
        @required
        itemId: String
    }
    output: Result
    errors: [
        Unavailable
    ]
}

resource Item {
    identifiers: {
        itemId: String
    }
    properties: {
        title: String
    }
    read: GetItem
    collectionOperations: [
        Search
    ]
}

structure Result {
    title: String
}

operation Search {
    input: Unit
    output: Unit
}
