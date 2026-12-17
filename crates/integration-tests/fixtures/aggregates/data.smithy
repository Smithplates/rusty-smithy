$version: "2.0"
metadata ids = [example#Rows$member, example#Index$key, example#Index$value, example#Choice$none]
namespace example
use keys#Label
use keys#notes
use keys#attrs

@notes
list Rows { @attrs member: Index }
map Index { @notes key: Label, value: Choice }
union Choice {
    @attrs rows: Rows
    none: Unit
    item: Item
}
structure Item { children: Rows }
apply Index$value @attrs
