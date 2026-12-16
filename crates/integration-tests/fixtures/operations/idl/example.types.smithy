$version: "2.1"

namespace example.types

@error("client")
structure BadRequest {}

@error("server")
structure Failure {}

string Message

structure NamedInput {}

structure NamedOutput {}

operation Write {
    input := {}
    output := {}
}
