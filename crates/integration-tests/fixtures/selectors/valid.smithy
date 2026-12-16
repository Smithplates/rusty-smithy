$version: "2.0"
namespace example.selectors

@trait(selector: "operation -[input]-> structure > member[trait|required] :test(> string)")
structure key {}

operation Get { input: Request }
structure Request {
    @required
    @key
    name: String
}
