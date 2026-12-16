$version: "2.0"
namespace example

@default(3)
integer Attempts

structure Settings {
    missing: Attempts
    different: Attempts = 4
    invalid: Integer = "3"
}
