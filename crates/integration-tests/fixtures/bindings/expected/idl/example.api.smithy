$version: "2.1"

namespace example.api

use example.data#ItemId

structure Key {
    @required
    id: ItemId
}

@readonly
operation Read {
    input := {
        @required
        id: ItemId
    }
    output := {
        title: String
    }
}
