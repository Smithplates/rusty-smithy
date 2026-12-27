$version: "2.0"
namespace example

use smithplates.codegen.http#httpService
use smithplates.codegen.sql#DerivedStruct
use smithplates.codegen.sql#sqlDeriveSelectOne
use smithplates.codegen.sql#sqlPrimaryKey
use smithplates.codegen.sql#sqlService
use smithplates.codegen.sql#sqlTable

@httpService
service Catalog {
    version: "1"
    operations: [ReadItem, ReadSecret]
}

@readonly
@tags(["items"])
@http(method: "GET", uri: "/item", code: 200)
operation ReadItem { output: Item }

@readonly
@tags(["internal"])
@http(method: "GET", uri: "/secret", code: 200)
operation ReadSecret { output: Secret }

@sqlTable(name: "items")
structure Item {
    @required
    @sqlPrimaryKey
    id: Integer
}

@tags(["internal"])
@sqlTable(name: "secrets")
structure Secret {
    @required
    @sqlPrimaryKey
    id: Integer
}

@sqlService
service ItemRepository {
    version: "1"
    operations: [GetItem]
}

@sqlDeriveSelectOne(targetTable: "example#Item")
operation GetItem {
    input: DerivedStruct
    output: Item
}
