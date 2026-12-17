$version: "2.0"
namespace example

@length(min: 2)
string Name

@range(min: 1)
integer Count

@pattern("^a")
@default("z")
string Code

structure Input {
    name: Name = "é"
    count: Count = 0
    @range(max: 2)
    limit: Integer = 3
    @length(min: 1)
    bytes: Blob = ""
    nullable: Name = null
}
