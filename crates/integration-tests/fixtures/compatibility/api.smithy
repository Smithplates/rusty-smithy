$version: "2.1"
metadata signature = #hex "c3 a9"

namespace example.api

use example.types#Base
use example.types#Label
use example.types#Query
use smithy.protocols#indexed

@indexed
service Catalog with [Base] {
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
