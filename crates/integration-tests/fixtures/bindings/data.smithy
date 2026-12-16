$version: "2.0"
namespace example.data

use example.api#Read

resource Item {
    identifiers: { id: ItemId }
    properties: { title: String }
    read: Read
}

string ItemId
