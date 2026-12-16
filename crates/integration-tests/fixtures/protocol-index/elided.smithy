$version: "2.1"
namespace example

use smithy.protocols#indexed
use smithy.protocols#idx

@indexed
service Catalog {
    version: "1"
    resources: [Item]
}

resource Item {
    identifiers: {id: String}
    properties: {title: String}
    read: Read
}

@mixin
structure Keys {
    id: String
}

@readonly
operation Read {
    input := for Item with [Keys] {
        @required
        1. $id
    }
    output := for Item {
        @idx(1)
        $title
    }
}
