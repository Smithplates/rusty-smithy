$version: "2.1"

namespace example

@default(3)
integer Attempts

@default([])
list Labels {
    member: String
}

@default("fast")
enum Mode {
    QUICK = "fast"
    SLOW
}

map Options {
    key: String
    value: Attempts
}

operation Run {
    input := {
        mode: Mode = "fast"
        attempts: Attempts = null
    }
    output := {
        mode: Mode = null
        status: Status = 1
    }
}

structure Settings {
    attempts: Attempts = 3
    optional: Attempts = null
    enabled: Boolean = true
    labels: Labels = []
    options: Options = {}
    title: String = "example"
}

intEnum Status {
    WAITING = 0
    READY = 1
}
