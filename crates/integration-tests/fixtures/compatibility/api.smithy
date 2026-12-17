$version: "2.1"
metadata signature = #hex "c3 a9"

namespace example.api

use example.types#Label
use example.types#Query
use smithy.protocols#indexed

@indexed
service Catalog {
    version: "2026-01-01"
    operations: [Search]
}

@readonly
operation Search {
    input := for Query {
        2. searchFilters: {String: [Label]} = {}
        1. $query
    }
    output := {
        1. results: [Label] = []
    }
}
