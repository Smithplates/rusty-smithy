$version: "2.1"

namespace example

@default(3)
integer Attempts

@default([])
list Labels {
    member: String
}

map Options {
    key: String
    value: Attempts
}

structure Settings {
    attempts: Attempts = 3
    optional: Attempts = null
    enabled: Boolean = true
    labels: Labels = []
    options: Options = {}
    title: String = "example"
}
