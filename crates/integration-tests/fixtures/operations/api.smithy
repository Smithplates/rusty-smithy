$version: "2.0"
$operationInputSuffix: "Request"
$operationOutputSuffix: "Response"
namespace example.api

use example.types#Failure
use example.types#Message
use example.types#NamedInput
use example.types#Filters
use example.types#Results

operation Empty {}

@readonly
operation Read {
    errors: [Failure, example.types#BadRequest]
    input :=
        /// Search parameters.
        @sensitive {
            @required
            query: Message
            filters: Filters
            limit: Integer
        }
    output := {
        result: Message
        matches: Results
    }
}

operation Named {
    output: example.types#NamedOutput
    input: NamedInput
}
