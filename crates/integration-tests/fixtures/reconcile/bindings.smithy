$version: "2.0"
namespace example.bound

@smithy.protocols#indexed
service Catalog {
    version: "1"
    resources: [Item]
}

resource Item {
    identifiers: {id: Key}
    read: Read
}

string Key

@mixin
structure Keys {
    id: Key
}

@readonly
operation Read {
    input: example#Request
}
