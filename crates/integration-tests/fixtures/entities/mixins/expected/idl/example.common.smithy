$version: "2.1"

namespace example.common

@mixin
service Base {
    version: "base"
    operations: [
        Ping
    ]
    resources: [
        Item
    ]
    errors: [
        Down
    ]
    rename: {
        "example.common#Reply": "BaseReply"
    }
}

@error("server")
structure Down {}

@readonly
operation Get {
    input: Unit
    output: Reply
}

resource Item with [Tagged] {
    read: Get
}

operation Ping {
    input: Unit
    output: Unit
}

@mixin
service Regional with [Base] {
    version: "regional"
    rename: {
        "example.common#Reply": "RegionalReply"
    }
}

structure Reply {}

@mixin
@tags([
    "shared"
])
resource Tagged {
}
