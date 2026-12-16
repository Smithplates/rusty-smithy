#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
pin=4a9450b5a32d46e16cec876c0c1c0ec0948d593a
base=https://raw.githubusercontent.com/smithy-lang/smithy/$pin/smithy-protocol-traits/src/main
export CLASSPATH="$work:${SMITHY_JAVA_CP:?Set the pinned model classpath}"
for name in IdxTrait IndexedTrait IndexedTraitValidator; do
  curl -fsSL "$base/java/software/amazon/smithy/protocol/traits/$name.java" -o "$work/$name.java"
done
curl -fsSL "$base/resources/META-INF/smithy/smithy.protocols.indexed.smithy" -o "$work/indexed.smithy"
diff -u indexed.smithy "$work/indexed.smithy"
javac -encoding UTF-8 -d "$work" "$work"/*.java Events.java ../assembly/Interchange.java
services=$work/META-INF/services
mkdir -p "$services"
printf '%s\n' 'software.amazon.smithy.protocol.traits.IdxTrait$Provider' \
  'software.amazon.smithy.protocol.traits.IndexedTrait$Provider' \
  > "$services/software.amazon.smithy.model.traits.TraitService"
echo software.amazon.smithy.protocol.traits.IndexedTraitValidator \
  > "$services/software.amazon.smithy.model.validation.Validator"
LC_ALL=C
GLOBIGNORE=indexed.smithy
java -Djava.io.tmpdir="$work" Events "$work/indexed.smithy" *.smithy > "$work/events.txt"
java -Djava.io.tmpdir="$work" Interchange "$work/elided" indexed.smithy elided.smithy
java -Djava.io.tmpdir="$work" Interchange "$work/reconciled" indexed.smithy ../reconcile/{bindings,elided,explicit}.smithy
java -Djava.io.tmpdir="$work" Interchange "$work/reverse" ../reconcile/{explicit,elided,bindings}.smithy indexed.smithy
diff -u "$work/reconciled/model.json" "$work/reverse/model.json"
if [[ ${1:-} == --regenerate ]]; then
  cp "$work/events.txt" events.txt
  cp "$work/elided/model.json" elided.json
  cp "$work/reconciled/model.json" ../reconcile/bound.json
fi
diff -u events.txt "$work/events.txt"
diff -u elided.json "$work/elided/model.json"
diff -u ../reconcile/bound.json "$work/reconciled/model.json"
