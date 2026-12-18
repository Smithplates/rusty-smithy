$version: "2.0"
namespace example.schema

@trait
@length(min: 2, max: 2)
list records { member: Record }

structure Record {
    @required
    choice: Choice
    @range(min: -1, max: 1)
    count: Byte
}

union Choice {
    text: String
    flag: Boolean
}

@records([{choice: {text: "one"}, count: -1}])
string S
apply S @records([{choice: {flag: true}, count: 1}])
