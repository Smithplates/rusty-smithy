$version: "2.1"
namespace example.store

service Store {
    resources: [Entry]
    rename: { "example.io#Key": "ExternalKey" }
}

resource Entry {
    operations: [Browse]
}

operation Browse {
    output := {
        local: Key
        groups: {String: [example.io#Key]} = {}
    }
}

structure Key {}
