$version: "2.1"

namespace keys

@trait
map attrs {
    key: String
    value: String
}

string Label

@trait
list notes {
    member: String
}
