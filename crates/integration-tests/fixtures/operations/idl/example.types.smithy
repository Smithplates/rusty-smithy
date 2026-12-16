$version: "2.1"

namespace example.types

@error("client")
structure BadRequest {}

@error("server")
structure Failure {}

enum Field {
    TITLE = "title"
    BODY = "body"
}

map Filters {
    key: Field
    value: Rank
}

string Message

structure NamedInput {}

structure NamedOutput {}

intEnum Rank {
    EXACT = 1
    PARTIAL = 2
}

union Result {
    found: Message
    missing: Unit
}

list Results {
    member: Result
}

operation Write {
    input := {}
    output := {}
}
