$version: "2.0"
namespace example

service Store with [base#Common] {
    operations: [base#Read]
    version: "v1"
    resources: [example#Item]
}

resource Item {
    identifiers: { id: base#Key }
}

structure Result with [base#Fields] {
    @default(1)
    @smithy.protocols#idx(1)
    count: smithy.api#Integer
}
