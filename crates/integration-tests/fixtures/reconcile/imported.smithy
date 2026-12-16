$version: "2.0"
namespace example
use types#Text

@sensitive
structure Record {
    @required
    value: Text
    count: Integer
}
