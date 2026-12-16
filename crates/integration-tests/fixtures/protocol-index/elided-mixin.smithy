$version: "2.1"
namespace example

@mixin
structure Fields {
    name: String
}

@mixin
structure More with [Fields] {
    1. $name
}
