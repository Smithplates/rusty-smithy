$version: "2.0"
namespace example

use smithy.protocols#indexed
use smithy.protocols#idx

@indexed
service Catalog {
    version: "1"
    operations: [Put]
}

operation Put {
    input: PutInput
}

@input
structure PutInput {
    @idx(1)
    values: Values
}

list Values {
    member: Value
}

union Value {
    text: String
}

structure Unreachable {
    name: String
}
