$version: "2.0"
namespace example
use smithy.protocols#idx

structure R {
    @idx(0) x: String
    @idx(1) a: String
    @idx(1) b: String
    y: String
}
