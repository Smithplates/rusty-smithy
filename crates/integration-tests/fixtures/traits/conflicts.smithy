$version: "2.0"
namespace example.traits

@trait(conflicts: [second, third])
structure first {}

@trait
structure second {}

@trait
structure third {}

@first @second string Value
apply Value @third

@idempotent @readonly operation Get {}

structure Record {
    @required @recommended name: String
}
