$version: "2.0"
namespace example.notes

@trait
structure note {
    value: String
}

@trait
document marker

/// A record.
@marker
@note
structure Record {
    @tags(["local"])
    field: String
}

@marker
string A
