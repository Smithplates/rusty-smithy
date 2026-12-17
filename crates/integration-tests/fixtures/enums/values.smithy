$version: "2.0"
namespace example.enums

map Palette {
    key: Color
    value: Offset
}

enum Color {
    /// Default spelling
    RED
    @deprecated
    BLUE = "ocean",
    @enumValue("leaf")
    GREEN
    AMBER
}

apply Color$AMBER @enumValue("gold")

intEnum Offset {
    MAX = 2147483647
    MIN = -2147483648
    @enumValue(0)
    ZERO
}
