$version: "2.0"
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
    title: String
}

apply Settings$title @default("example")

@default("fast")
enum Mode {
    QUICK = "fast"
    SLOW
}

intEnum Status {
    WAITING = 0
    READY = 1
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
