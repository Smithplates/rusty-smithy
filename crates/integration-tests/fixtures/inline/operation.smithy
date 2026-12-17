$version: "2.1"
namespace example.io

enum Key {
    A = "a"
}

operation Read {
    input := {
        @documentation("Names")
        names: [String] = []
        key: Key = "a"
    }
    output := {
        groups: {Key: [String]} = {}
    }
}
