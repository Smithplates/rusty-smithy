$version: "2.1"
namespace example

resource Item {
    identifiers: {id: String}
}

@mixin
structure Fields {
    name: String
}

structure Duplicate for Item with [Fields] {
    1. $id
    1. $name
}

structure Missing for Item with [Fields] {
    1. $name
    $id
}

structure Gap with [Fields] {
    2. $name
}
