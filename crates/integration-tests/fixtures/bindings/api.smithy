$version: "2.0"
namespace example.api

use example.data#Item

structure Key for Item {
    @required
    $id
}

@readonly
operation Read {
    input := for Item {
        @required
        $id
    }
    output := for example.data#Item {
        $title
    }
}
