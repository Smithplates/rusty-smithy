# Smithy 2.0 assembly reference

`weather.smithy` uses an import, an absolute ID, a forward reference and
a prelude type. `expected.txt` records the Java assembler's resolved
`references` metadata (including a quoted string and member ID) and user shapes in
ID order, with members in declaration order. Rust tests read it without Java.

To regenerate from this directory on Linux with JDK 25:

```sh
work=$(mktemp -d)
pin=4a9450b5a32d46e16cec876c0c1c0ec0948d593a
curl -fsSL "https://codeload.github.com/smithy-lang/smithy/tar.gz/$pin" |
  tar xz -C "$work" --strip-components=1
find "$work"/smithy-{model,utils,jmespath}/src/main/java -name '*.java' \
  ! -name module-info.java > "$work/sources.txt"
javac -encoding UTF-8 -d "$work/classes" @"$work/sources.txt"
cp="$work/classes:$work/smithy-model/src/main/resources"
java -cp "$cp" Projection.java weather.smithy types.smithy > expected.txt
java -cp "$cp" Projection.java types.smithy weather.smithy | diff -u expected.txt -
```
