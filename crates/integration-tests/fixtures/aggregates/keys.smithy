$version: "2.0"
namespace keys

string Label

@trait
list notes { member: String }

@trait
map attrs { key: String, value: String }
