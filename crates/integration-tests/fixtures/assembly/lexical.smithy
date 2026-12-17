$version: """
    2.0"""
// Adapted from the upstream optional-commas fixture.
//𐿿 U+10FFF at ABNF limit
//𑀀 U+11000 above ABNF limit
,,,,,,
metadata	data = {,items, // café
    : , [1"two", true,, null],,
    text: """
        first
          second
      """
}
