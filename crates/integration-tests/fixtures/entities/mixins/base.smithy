$version: "2.0"
namespace example.common

@mixin
service Base {
    version: "base"
    operations: [Ping]
    resources: [Item]
    errors: [Down]
    rename: { "example.common#Reply": "BaseReply" }
}

@mixin
service Regional with [Base] {
    version: "regional"
    rename: { "example.common#Reply": "RegionalReply" }
}

@mixin
@tags(["shared"])
resource Tagged {}

resource Item with [Tagged] {
    read: Get
}

@readonly
operation Get {
    output: Reply
}

operation Ping {}

structure Reply {}

@error("server")
structure Down {}
