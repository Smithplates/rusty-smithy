$version: "2.0"
namespace example.compose

@mixin
@tags(["shared"])
resource Tagged {}

resource Item with [Tagged] {
    identifiers: { id: Key }
}

string Key

@mixin
structure Identity for Item {
    $id
}

@mixin
structure Fields with [Identity] {
    count: Integer = 1
}

@mixin
structure Alternate {
    @documentation("Alternate key")
    id: Key
}

operation Fetch {
    input := for Item with [Fields, Alternate] {
        @required
        $id
        $count = 2
    }
    output := with [Fields] {
        $count = null
        $id
    }
}
