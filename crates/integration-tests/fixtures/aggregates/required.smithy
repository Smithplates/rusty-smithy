$version: "2.0"
namespace example

structure Prefix { @required root: Root }
structure Root { @required branch: Branch }
structure Branch { leaf: String, @required root: Root }
