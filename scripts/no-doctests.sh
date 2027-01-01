#!/usr/bin/env bash
set -euo pipefail

(( $# )) || exit 0

found=$(awk '
  function reset() { can_start = 1; fence = ""; items = 0; in_code = 0 }
  function report(what) { print FILENAME ":" FNR ": " what }
  function runs_as_rust(info,    parts, n, i) {
    n = split(info, parts, /[ \t,]+/)
    if (info == "") return 1
    for (i = 1; i <= n; i++) if (parts[i] == "rust") return 1
    return parts[1] ~ /^(should_panic|no_run|ignore.*|compile_fail|test_harness|standalone_crate|edition[0-9]+|E[0-9]+|\{.*)$/
  }
  function doc(text,    indent, base, body, marker, info, mark, rest) {
    gsub(/\t/, "    ", text)
    sub(/^ /, "", text)
    while (sub(/^ ? ? ?> ?/, "", text)) {}
    if (text !~ /[^ ]/) { can_start = 1; return }
    match(text, /[^ ]/)
    indent = RSTART - 1
    body = substr(text, RSTART)
    if (fence != "") {
      if (index(body, fence) == 1) {
        rest = body
        gsub(substr(fence, 1, 1), "", rest)
        if (rest !~ /[^ ]/) { fence = ""; can_start = 1 }
      }
      return
    }
    marker = body ~ /^([-*+]|[0-9]+[.)]) +/
    while (items > 0 && indent < column[items] && (can_start || marker)) items--
    base = items > 0 ? column[items] : 0
    if (indent >= base + 4) {
      if (can_start && !in_code) { report("an indented code block"); in_code = 1 }
      return
    }
    in_code = 0
    if (marker) {
      match(body, /^([-*+]|[0-9]+[.)]) +/)
      column[++items] = indent + RLENGTH
      body = substr(body, RLENGTH + 1)
    }
    if (body ~ /^(```|~~~)/) {
      match(body, /^(`+|~+)/)
      mark = substr(body, 1, RLENGTH)
      info = substr(body, RLENGTH + 1)
      gsub(/^[ \t]+|[ \t]+$/, "", info)
      if (!(mark ~ /`/ && info ~ /`/)) {
        fence = mark
        can_start = 0
        if (runs_as_rust(info)) report("a code fence that rustdoc runs")
        return
      }
    }
    can_start = body ~ /^#+( |$)/ || body ~ /^(=+|---+|\*\*\*+|___+) *$/
  }
  function block_line(text,    ends) {
    ends = index(text, "*/")
    if (ends) text = substr(text, 1, ends - 1)
    doc(text)
    if (ends) { in_block = 0; reset() }
  }
  FNR == 1 { in_block = 0; reset() }
  { sub(/\r$/, "") }
  in_block {
    line = $0
    for (i = 0; i < margin && substr(line, 1, 1) == " "; i++) line = substr(line, 2)
    sub(/^ *\*( |$)/, " ", line)
    block_line(line)
    next
  }
  /^[ \t]*\/\/(\/|!)/ && !/^[ \t]*\/\/\/\// {
    line = $0
    sub(/^[ \t]*\/\/(\/|!)/, "", line)
    doc(line)
    next
  }
  /^[ \t]*\/\*(\*|!)/ && !/^[ \t]*\/\*\*(\*|\/)/ {
    match($0, /[^ \t]/)
    margin = RSTART - 1
    line = $0
    sub(/^[ \t]*\/\*(\*|!)/, "", line)
    reset()
    in_block = 1
    block_line(line)
    next
  }
  { reset() }
  /(^|[\[(,])[ \t]*doc[ \t]*=[ \t]*include_str!/ { report("a doc attribute that includes a file") }
  /(^|[\[(,])[ \t]*doc[ \t]*=[ \t]*r?#*"[^"]*(```|~~~)/ { report("a doc attribute with a code fence") }
' "$@")

if [[ -n "$found" ]]; then
  printf 'rustdoc would run these as tests, and nothing here runs doctests:\n%s\n' "$found" >&2
  printf 'write a normal test instead, or mark the block `text`\n' >&2
  exit 1
fi
