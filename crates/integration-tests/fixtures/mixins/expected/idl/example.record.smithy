$version: "2.1"

namespace example.record

use example.base#Base
use example.base#Left

structure Record with [
    Left
    Right
] {
    extra: Boolean
}

apply Record$id @documentation("Record ID")

apply Record$left @required

@mixin
structure Right with [Base] {
    right: Integer
}
