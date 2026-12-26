# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
"""Write another patch number of the same length into an x86_64 program.

usage: patch.py <old> <new> <program> <output>
"""

import re
import sys

old, new = (text.encode() for text in sys.argv[1:3])
assert old[:4] == new[:4] and len(old) == len(new) and len(old) in (5, 6), "only the patch number may change"
with open(sys.argv[3], "rb") as file:
    program = bytearray(file.read().replace(old, new))

# The compiler also stores short texts with two instructions, one for the first four characters and
# one for the rest, with others between them.
store = rb"\xc6" if len(old) == 5 else rb"\x66\xc7"
rest = re.compile(store + rb"[\x40-\x47]\x04" + re.escape(old[4:]))
for first in re.finditer(rb"\xc7[\x00-\x07]" + re.escape(old[:4]), bytes(program)):
    start = max(first.start() - 80, 0)
    for found in rest.finditer(bytes(program[start : first.end() + 80])):
        end = start + found.end()
        program[end - len(old) + 4 : end] = new[4:]

with open(sys.argv[4], "wb") as file:
    file.write(program)
