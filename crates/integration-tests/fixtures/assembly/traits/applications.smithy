$version: "2.0"
namespace example.client
use example.notes#Record
use example.notes#note

apply Record @note({})
apply Record$field {
    @note(value: "detail")
    @tags(["external"])
    @required
}
