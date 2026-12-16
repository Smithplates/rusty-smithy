$version: "2.0"
namespace example

structure Request with [example.bound#Keys] {
    @required
    @smithy.protocols#idx(1)
    id: example.bound#Key
}
