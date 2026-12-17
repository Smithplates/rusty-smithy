$version: "2.1"
metadata signature = #hex "c3 a9"

namespace example.api

use example.types#Label
use smithy.protocols#indexed

@indexed
service Catalog {
    version: "2026-01-01"
    operations: [Search]
}

@readonly
operation Search {
    input := {
        2. searchFilters: {String: [Label]} = {}
        1. query: Label
    }
    output := {
        1. results: [Label] = []
    }
}
