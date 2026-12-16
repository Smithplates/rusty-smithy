$version: "2.1"

namespace example.compose

@mixin
structure Alternate {
    /// Alternate key
    id: Key
}

operation Fetch {
    input := with [
        Fields
        Alternate
    ] {}
    output := with [Fields] {}
}

apply FetchInput$id @required

apply FetchInput$count @default(2)

apply FetchOutput$count @default(null)

@mixin
structure Fields with [Identity] {
    count: Integer = 1
}

@mixin
structure Identity {
    id: Key
}

resource Item with [Tagged] {
    identifiers: {
        id: Key
    }
}

string Key

@mixin
@tags([
    "shared"
])
resource Tagged {
}
