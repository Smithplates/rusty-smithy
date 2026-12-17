$version: "2.0"
namespace example

union Choice { only: Record }
structure Record { @required choice: Choice }
