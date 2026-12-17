#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
pin=4a9450b5a32d46e16cec876c0c1c0ec0948d593a
if [[ -z ${SMITHY_JAVA_CP:-} ]]; then
  curl -fsSL "https://codeload.github.com/smithy-lang/smithy/tar.gz/$pin" |
    tar xz -C "$work" --strip-components=1
  find "$work"/smithy-{model,utils,jmespath}/src/main/java -name '*.java' \
    ! -name module-info.java > "$work/sources.txt"
  javac -encoding UTF-8 -d "$work/classes" @"$work/sources.txt"
  SMITHY_JAVA_CP="$work/classes:$work/smithy-model/src/main/resources"
  export SMITHY_LOADER="$work/smithy-model/src/test/resources/software/amazon/smithy/model/loader"
fi
export CLASSPATH="$work:$SMITHY_JAVA_CP"
javac -d "$work" Interchange.java Diagnostics.java
java Interchange "$work/expected" weather.smithy types.smithy
java Interchange "$work/rejected" conflict.smithy
java Interchange "$work/lexical" lexical.smithy
java Interchange "$work/traits" traits/definitions.smithy traits/applications.smithy
java Interchange "$work/mixed" ../compatibility/{api,types}.smithy ../protocol-index/indexed.smithy
java Interchange "$work/reverse" ../protocol-index/indexed.smithy ../compatibility/{types,api}.smithy
diff -ru "$work/mixed" "$work/reverse"
expect_lexical_error() {
  local input=$1 message=$2
  if java Interchange "$work/invalid" "$input" 2>"$work/lexical-error.log"; then
    echo "Java accepted $input" >&2
    return 1
  fi
  if ! grep -Fq -- "$message" "$work/lexical-error.log"; then
    echo "Expected Java diagnostic for $input: $message" >&2
    cat "$work/lexical-error.log" >&2
    return 1
  fi
}
expect_lexical_error incomplete-decimal.smithy "line 4, column 16: Invalid number '1.'"

# Ordinary text blocks use 2.0; tagged raw blocks require 2.1. The closers end at EOF.
printf '%s' $'$version: "2.0"\nmetadata k="""é"""' > "$work/text-block-opening.smithy"
expect_lexical_error "$work/text-block-opening.smithy" \
  "line 2, column 12: Error parsing text block: Text block must start with a new line | Model"
printf '%s' $'$version: "2.0"\nmetadata k="""\r\né\r\n""' > "$work/text-block-closing.smithy"
expect_lexical_error "$work/text-block-closing.smithy" \
  "line 2, column 12: Error parsing text block: Syntax error at line 4, column 3: Expected: '\"', but found '[EOF]' | Model"
printf '%s' $'$version: "2.1"\nmetadata k=#re"""é"""' > "$work/raw-text-block-opening.smithy"
expect_lexical_error "$work/raw-text-block-opening.smithy" \
  "java.lang.RuntimeException: Text block must start with a new line"
printf '%s' $'$version: "2.1"\nmetadata k=#re"""\r\né\r\n""' > "$work/raw-text-block-closing.smithy"
expect_lexical_error "$work/raw-text-block-closing.smithy" \
  "java.lang.RuntimeException: Syntax error at line 4, column 3: Expected: '\"', but found '[EOF]'"

mkdir "$work/diagnostics"
for input in diagnostics/*.smithy; do
  java Diagnostics "$input" > "$work/${input%.smithy}.txt"
done
if [[ ${1:-} == --regenerate ]]; then
  cp "$work/mixed/model.json" ../compatibility/model.json
  cp -R "$work/expected" "$work/rejected" .
  cp "$work/lexical/model.json" lexical.json
  cp "$work/traits/model.json" traits/model.json
  cp "$work"/diagnostics/*.txt diagnostics/
fi
diff -u ../compatibility/model.json "$work/mixed/model.json"
diff -ru --exclude='*.smithy' diagnostics "$work/diagnostics"
diff -u lexical.json "$work/lexical/model.json"
diff -u traits/model.json "$work/traits/model.json"
diff -ru expected "$work/expected"
diff -ru rejected "$work/rejected"
export SMITHY_ROUNDTRIP_DIR="$work"
cargo test --locked -p integration-tests --test integration versions:: -- --ignored --test-threads=2
cargo test --locked -p integration-tests --test integration assembly::live_ -- --ignored --test-threads=2
if [[ -n ${SMITHY_LOADER:-} ]]; then
  cargo test --locked -p integration-tests --test integration assembly::upstream_ -- --ignored
fi
