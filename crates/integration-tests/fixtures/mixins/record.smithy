$version: "2.0"

namespace example.record

use example.base#Base
use example.base#Left

@mixin
structure Right with [Base] {
    right: Integer
}

structure Record with [Left, Right] {
    @documentation("Record ID")
    id: String
    extra: Boolean
}

apply Record$left @required
