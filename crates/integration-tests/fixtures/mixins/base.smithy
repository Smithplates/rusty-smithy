$version: "2.0"

namespace example.base

@mixin(localTraits: [documentation])
@documentation("Only on Base")
@tags(["shared"])
structure Base {
    @required
    @documentation("Base ID")
    id: String
}

@mixin
structure Left with [Base] {
    left: String
}
