$version: "2.1"

namespace example.shop

use example.common#Regional
use example.common#Tagged

resource Cart with [Tagged] {
}

@mixin
service Local {
    operations: [
        Sell
    ]
    errors: [
        Refused
    ]
}

@error("client")
structure Refused {}

structure Reply {}

operation Sell {
    input: Unit
    output: Reply
}

service Store with [
    Regional
    Local
] {
    operations: [
        Sell
    ]
    resources: [
        Cart
    ]
}
