$version: "2.1"

namespace example.api

use example.types#BadRequest
use example.types#Failure
use example.types#Filters
use example.types#Message
use example.types#NamedInput
use example.types#NamedOutput
use example.types#Results

operation Empty {
    input: Unit
    output: Unit
}

operation Named {
    input: NamedInput
    output: NamedOutput
}

@readonly
operation Read {
    input: ReadRequest
    output: ReadResponse
    errors: [
        BadRequest
        Failure
    ]
}

/// Search parameters.
@input
@sensitive
structure ReadRequest {
    @required
    query: Message
    filters: Filters
    limit: Integer
}

@output
structure ReadResponse {
    @required
    result: Message
    matches: Results
}
