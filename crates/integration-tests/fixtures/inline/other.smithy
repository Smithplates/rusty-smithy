$version: "2.1"
namespace example.data

structure Other {
    names: [example.types#Name]
    local: [Name]
    groups: {smithy.api#String: [example.types#Name]}
}
string Name
