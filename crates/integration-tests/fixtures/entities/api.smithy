$version: "2.0"
namespace example.api

use example.data#Catalog

service Store {
    version: "2026-01-01"
    operations: [Ping]
    resources: [Catalog]
    errors: [Unavailable]
    rename: { "example.data#Result": "ItemResult" }
}

operation Ping {
    output: Result
}

structure Result {}

@error("server")
structure Unavailable {}
