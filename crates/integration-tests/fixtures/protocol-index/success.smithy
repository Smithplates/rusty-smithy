$version: "2.1"
namespace example

structure Record {
    2. value: Value
    1. name: String
}

union Value {
    1. text: String
    2. count: Integer
}
