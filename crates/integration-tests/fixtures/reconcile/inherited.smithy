$version: "2.0"
namespace example
use base#Common
use base#Fields
use base#Key
use smithy.protocols#indexed

@indexed
service Store with [Common] {
    resources: [Item]
}

resource Item {
    identifiers: { id: Key }
}

structure Result with [Fields] {}
apply Result$count @smithy.protocols#idx(1)
