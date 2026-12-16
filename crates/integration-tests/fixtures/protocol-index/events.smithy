$version: "2.1"
namespace example

use smithy.protocols#indexed

@indexed
service Feed {
    version: "1"
    operations: [Subscribe]
}

operation Subscribe {
    input: SubscribeInput
    output: SubscribeOutput
}

@input
structure SubscribeInput {
    @required
    data: Data
}

@streaming
blob Data

@output
structure SubscribeOutput {
    events: Events
}

@streaming
union Events {
    1. update: Update
}

structure Update {
    @eventHeader
    key: String
    @eventPayload
    body: String
}
