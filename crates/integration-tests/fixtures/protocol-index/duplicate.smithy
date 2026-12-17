$version: "2.0"
namespace example

use smithy.protocols#idx

union Value {
    @idx(1)
    text: String
    @idx(1)
    count: Integer
}
