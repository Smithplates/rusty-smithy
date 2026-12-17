$version: "2.1"
namespace example.data
use example.types#Name

structure Record {
    names: [Name]
    groups: [{String: [example.types#Name]}]
}
union Choice { names: [Name] }
list Rows { member: [Name] }
map Table { key: String, value: [Name] }
