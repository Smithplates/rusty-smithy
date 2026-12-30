$version: "2.0"
namespace demo

use smithplates.capnp#ordinal
use smithplates.capnp#schema
use smithplates.cli#arg
use smithplates.cli#command
use smithplates.cli#flag
use smithplates.cli#option
use smithplates.codegen.http#httpService
use smithplates.codegen.sql#DerivedStruct
use smithplates.codegen.sql#sqlDeriveSelectOne
use smithplates.codegen.sql#sqlPrimaryKey
use smithplates.codegen.sql#sqlService
use smithplates.codegen.sql#sqlTable

service Tools {
    version: "1"
    operations: [PutRecord, ReadItem, LoadItem]
}

@command(path: ["records", "put"])
operation PutRecord {
    input: PutRecordInput
    output: Receipt
}

structure PutRecordInput {
    @required
    @arg(position: 1)
    name: String

    @option(short: "d", encoding: "json")
    detail: Document

    @option(encoding: "base64")
    payload: Blob

    @flag(short: "n")
    dryRun: Boolean
}

structure Receipt {
    @required
    accepted: Boolean
}

@httpService
service Catalog {
    version: "1"
    operations: [ReadItem]
}

@readonly
@tags(["items"])
@http(method: "GET", uri: "/items/{id}", code: 200)
operation ReadItem {
    input: ReadItemInput
    output: Item
}

structure ReadItemInput {
    @required
    @httpLabel
    id: Integer
}

@sqlService
service Repository {
    version: "1"
    operations: [LoadItem]
}

@sqlDeriveSelectOne(targetTable: "demo#Item")
operation LoadItem {
    input: DerivedStruct
    output: Item
}

@sqlTable(name: "items")
structure Item {
    @required
    @sqlPrimaryKey
    id: Integer

    @required
    name: String
}

@schema(id: "0xeedcba9876543210")
structure Record {
    @required
    @ordinal(0)
    id: Integer

    @required
    @ordinal(1)
    name: String
}
