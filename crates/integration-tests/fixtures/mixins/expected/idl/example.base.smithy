$version: "2.1"

namespace example.base

/// Only on Base
@mixin(
    localTraits: [
        documentation
    ]
)
@tags([
    "shared"
])
structure Base {
    /// Base ID
    @required
    id: String
}

@mixin
structure Left with [Base] {
    left: String
}
