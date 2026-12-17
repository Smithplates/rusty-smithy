$version: "2.1"
namespace example

@mixin
structure Named {
    name: String
}

structure Record with [Named] {
    1. value: String
}
