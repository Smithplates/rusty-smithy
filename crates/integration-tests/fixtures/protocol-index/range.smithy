$version: "2.0"
namespace example

use smithy.protocols#idx

structure Record {
    @idx(0)
    name: String
    @idx(65536)
    value: String
}
