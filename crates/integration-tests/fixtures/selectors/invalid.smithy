$version: "2.0"
namespace example.selectors

@trait(selector: "operation -[input]-> structure > member[trait|required] :test(> string)")
structure key {}

operation Get { output: Reply }
structure Reply {
    @required
    name: String
}
apply Reply$name @key
