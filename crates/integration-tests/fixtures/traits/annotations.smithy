$version: "2.0"
namespace example.traits

/// Café
///
///   details
@deprecated()
structure Record {
    /// Label
    @required name: String
}

apply Record @tags(["top"])
apply example.traits#Record$name {
    @smithy.api#length(min: 1, "max": 20)
    @deprecated
}
