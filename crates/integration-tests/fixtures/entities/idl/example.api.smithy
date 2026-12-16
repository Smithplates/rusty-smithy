$version: "2.1"

namespace example.api

use example.data#Catalog

operation Ping {
    input: Unit
    output: Result
}

structure Result {}

service Store {
    version: "2026-01-01"
    operations: [
        Ping
    ]
    resources: [
        Catalog
    ]
    errors: [
        Unavailable
    ]
    rename: {
        "example.data#Result": "ItemResult"
    }
}

@error("server")
structure Unavailable {}
