$version: "2.0"
$operationInputSuffix: "Request"
$operationOutputSuffix: "Response"
namespace example.api

use example.types#Failure
use example.types#Message
use example.types#NamedInput

operation Empty {}

@readonly
operation Read {
    errors: [Failure, example.types#BadRequest]
    input :=
        /// Search parameters.
        @sensitive {
            @required
            query: Message
            limit: Integer
        }
    output := { result: Message }
}

operation Named {
    output: example.types#NamedOutput
    input: NamedInput
}
