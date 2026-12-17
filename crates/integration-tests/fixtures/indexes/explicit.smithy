$version: "2.0"
namespace example
use smithy.protocols#idx

structure Record {
    @required
    @idx(1)
    name: String
}
