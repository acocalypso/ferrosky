#!/bin/sh
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
#
# Print the text of a release: notes.md with the version and its section of CHANGELOG.md.
# Lines that begin with @MAC@ stay when the release has packages for the Mac, those with @NOMAC@ when not.

set -eu
export LC_ALL=C

[ "$#" -eq 2 ] && { [ "$2" = true ] || [ "$2" = false ]; } || {
    echo 'usage: sh packaging/release/notes.sh <version> <with Mac packages: true|false>' >&2
    exit 1
}
version=$1
if [ "$2" = true ]; then keep=@MAC@ drop=@NOMAC@; else keep=@NOMAC@ drop=@MAC@; fi
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
files="https://github.com/acocalypso/ferrosky/blob/v$version"
changes=$(mktemp)
trap 'rm -f -- "$changes"' EXIT
trap 'exit 1' HUP INT TERM

# A release page shows every line break, so wrapped lines are joined. Links in the changelog are relative
# to the repository.
awk -v start="## [$version]" '
    function flush() { if (text != "") print text; text = "" }
    /^## / { flush(); open = index($0, start) == 1; next }
    !open { next }
    /^ *$/ { flush(); if (begun) blank = 1; next }
    /^ *([-*] |[0-9]+\. |#)/ { flush() }
    {
        if (blank) print ""
        blank = 0
        begun = 1
        if (text == "") text = $0
        else { sub(/^ +/, ""); text = text " " $0 }
    }
    END { flush() }
' "$here/../../CHANGELOG.md" | sed "s#](\([a-zA-Z][^):]*\))#]($files/\1)#g" > "$changes"
[ -s "$changes" ] || {
    echo "CHANGELOG.md has no changes for $version" >&2
    exit 1
}
sed -e "/^$drop/d" -e "s/^$keep//" -e "s/@VERSION@/$version/g" -e "s#@FILES@#$files#g" \
    -e "/^@CHANGES@\$/{" -e "r $changes" -e 'd' -e '}' "$here/notes.md"
