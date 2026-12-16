$version: "2.0"
namespace example.types

use example.api#ReadResponse

apply ReadResponse$result @required

string Message
structure NamedInput {}
structure NamedOutput {}

enum Field {
    TITLE = "title"
    BODY = "body"
}

intEnum Rank {
    EXACT = 1
    PARTIAL = 2
}

map Filters {
    key: Field
    value: Rank
}

union Result {
    found: Message
    missing: Unit
}

list Results {
    member: Result
}

@error("client")
structure BadRequest {}

@error("server")
structure Failure {}

operation Write {
    input := {}
    output := {}
}
