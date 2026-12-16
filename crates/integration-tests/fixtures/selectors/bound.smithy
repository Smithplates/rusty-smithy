$version: "2.0"
namespace example.bound

@trait(selector: "resource -[read]-> operation -[input]-> structure > member[trait|required]:test(> string)")
structure readKey {}

resource Item {
    identifiers: { id: Key }
    read: Read
}
string Key

@mixin
structure Keys { id: Key }

@readonly
operation Read { input: Request }

structure Request for Item with [Keys] {
    @readKey
    $id
}
