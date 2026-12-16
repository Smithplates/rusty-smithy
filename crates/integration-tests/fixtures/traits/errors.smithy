$version: "2.0"
namespace example.schema

@trait
structure note {
    @required
    choice: Choice
}

union Choice { text: String }

@note
string Missing
@note(choice: {other: true})
string Unknown
@note(choice: {text: "ok"}, extra: 1)
string Warning
@externalDocumentation
string Empty
