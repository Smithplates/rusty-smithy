$version: "2.0"
namespace rusty.smithy.github

use smithplates.codegen.http#httpService

@httpService
service Repository {
    version: "1"
    operations: [GetRepository, GetReference, GetTag, GetCommit, GetTree, GetBlob]
}

@mixin
structure JsonAccept {
    @httpHeader("Accept")
    accept: String = "application/vnd.github+json"
}

@mixin
structure RawAccept {
    @httpHeader("Accept")
    accept: String = "application/vnd.github.raw+json"
}

@mixin
structure RepositoryPath {
    @required
    @httpLabel
    owner: String

    @required
    @httpLabel
    repo: String
}

@mixin
structure ObjectPath with [RepositoryPath] {
    @required
    @httpLabel
    sha: String
}

structure GetObjectInput with [JsonAccept, ObjectPath] {}

structure JsonResponse {
    @required
    @httpPayload
    body: Document
}

@readonly
@tags(["repositories"])
@http(method: "GET", uri: "/repos/{owner}/{repo}")
operation GetRepository {
    input := with [JsonAccept, RepositoryPath] {}
    output: JsonResponse
}

@readonly
@tags(["git"])
@http(method: "GET", uri: "/repos/{owner}/{repo}/git/ref/{reference+}")
operation GetReference {
    input := with [JsonAccept, RepositoryPath] {
        @required
        @httpLabel
        reference: String
    }
    output: JsonResponse
}

@readonly
@tags(["git"])
@http(method: "GET", uri: "/repos/{owner}/{repo}/git/tags/{sha}")
operation GetTag {
    input: GetObjectInput
    output: JsonResponse
}

@readonly
@tags(["git"])
@http(method: "GET", uri: "/repos/{owner}/{repo}/git/commits/{sha}")
operation GetCommit {
    input: GetObjectInput
    output: JsonResponse
}

@readonly
@tags(["git"])
@http(method: "GET", uri: "/repos/{owner}/{repo}/git/trees/{sha}")
operation GetTree {
    input: GetObjectInput
    output: JsonResponse
}

@readonly
@tags(["git"])
@http(method: "GET", uri: "/repos/{owner}/{repo}/git/blobs/{sha}")
operation GetBlob {
    input := with [RawAccept, ObjectPath] {}
    output := {
        @required
        @httpPayload
        body: Blob
    }
}
