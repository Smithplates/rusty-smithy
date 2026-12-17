$version: "2.0"
namespace example
use smithy.protocols#idx

structure R { @idx(2) x: String, @idx(2) y: String }
apply R$x @idx(1)
