$version: "2.0"
namespace example.graph

@trait(selector: "service ~> structure > member:test(> string)")
@range(min: 1, max: 5)
integer rank

service Tree {
    version: "1"
    operations: [Read]
}

@readonly
operation Read {
    input: ReadInput
    output: ReadOutput
    errors: [NotFound]
}

@input
structure ReadInput {
    @required
    root: Node
}

@output
structure ReadOutput {
    found: Boolean
}

@error("client")
structure NotFound {}

structure Node {
    next: Node
    @required
    branch: Branch
}

structure Branch {
    parent: Node
    @rank(5)
    @required
    label: String
}
