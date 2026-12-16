#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export CLASSPATH="$work:${SMITHY_JAVA_CP:?Set the pinned Java classes and resources classpath}"
javac -d "$work" ../assembly/{Interchange,Diagnostics}.java
java Interchange "$work/expected" data.smithy keys.smithy
java Interchange "$work/reversed" keys.smithy data.smithy
diff -ru "$work/expected" "$work/reversed"
for name in key empty cycle unit required blocked; do
    java Diagnostics "$name.smithy" > "$work/expected/$name.txt"
    grep -q '^ERROR ' "$work/expected/$name.txt"
done
if [[ ${1:-} == --regenerate ]]; then
    cp -R "$work/expected" .
fi
diff -ru expected "$work/expected"
