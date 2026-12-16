$version: "2.1"
namespace example.io

@mixin
enum Keys {
    FIRST = "first"
}

@default("first")
enum Key with [Keys] {
    SECOND
}

@mixin
structure Fields {
    names: [String] = []
    key: Key = "first"
}

@mixin
structure More with [Fields] {
    groups: {Key: [String]} = {}
}

operation Fetch {
    input := with [More] {
        $groups
        limit: Integer = 5
    }
    output := with [Fields] {
        $names = null
        count: Integer = 0
    }
}
