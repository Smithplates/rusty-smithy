$version: "2.0"
namespace example
use smithy.protocols#idx

structure R {
    @idx(Missing) x: String
    @idx(1) a: String
    @idx(1) b: String
    y: String
}
