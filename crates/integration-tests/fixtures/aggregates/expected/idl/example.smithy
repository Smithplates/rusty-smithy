$version: "2.1"

namespace example

use keys#attrs
use keys#Label
use keys#notes

union Choice {
    @attrs
    rows: Rows
    none: Unit
    item: Item
}

map Index {
    @notes([])
    key: Label
    @attrs
    value: Choice
}

structure Item {
    children: Rows
}

@notes([])
list Rows {
    @attrs
    member: Index
}
