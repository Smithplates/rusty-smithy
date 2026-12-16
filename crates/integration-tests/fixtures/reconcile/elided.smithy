$version: "2.1"
namespace example
use example.bound#Item
use example.bound#Keys

structure Request for Item with [Keys] {
    @required
    1. $id
}
