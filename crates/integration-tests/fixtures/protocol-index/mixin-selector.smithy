$version: "2.0"
namespace example

use smithy.protocols#idx

@mixin
structure Named {
    @idx(1)
    name: String
}
