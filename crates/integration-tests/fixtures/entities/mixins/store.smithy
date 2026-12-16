$version: "2.0"
namespace example.shop

use example.common#Regional
use example.common#Tagged

@mixin
service Local {
    operations: [Sell]
    errors: [Refused]
}

service Store with [Regional, Local] {
    resources: [Cart]
    operations: [Sell]
}

resource Cart with [Tagged] {}

operation Sell {
    output: Reply
}

structure Reply {}

@error("client")
structure Refused {}
