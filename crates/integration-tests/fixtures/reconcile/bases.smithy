$version: "2.0"
namespace base

@mixin
structure Fields {
    count: Integer = 1
}

@mixin
service Common {
    version: "v1"
    operations: [Read]
}

operation Read {
    output: example#Result
}

string Key
