#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$root/target/tmp"
work=$(mktemp -d "$root/target/tmp/no-doctests.XXXXXX")
trap 'rm -rf "$work"' EXIT

expect() {
  local want=$1 label=$2 line=${3:-} got=0 out
  cat > "$work/case.rs"
  out=$(bash "$root/scripts/no-doctests.sh" "$work/case.rs" 2>&1) || got=1
  if [[ "$got" != "$want" || ( -n "$line" && "$out" != *"case.rs:$line: "* ) ]]; then
    printf 'no doctests test failed: %s (want exit %s line %s, got %s)\n%s\n' "$label" "$want" "$line" "$got" "$out" >&2
    exit 1
  fi
}

expect 1 'a bare fence' 3 <<'RS'
/// Text.
///
/// ```
/// let a = 1;
/// ```
fn a() {}
RS

for info in rust no_run ignore should_panic compile_fail edition2024 'text,rust'; do
  expect 1 "a $info fence" 1 <<RS
//! \`\`\`$info
//! let a = 1;
//! \`\`\`
RS
done

expect 1 'a tilde fence in a list' 1 <<'RS'
/// - ~~~
///   let a = 1;
///   ~~~
fn a() {}
RS

expect 0 'fences of other languages' <<'RS'
/// ```text
/// ```
///
/// ```toml
/// a = 1
///
///     indented inside a fence
/// ```
///
/// ````sh
/// ```
/// ````
fn a() {}
RS

expect 1 'an indented block' 3 <<'RS'
/// Text.
///
///     let a = 1;
fn a() {}
RS

expect 1 'an indented block after a heading' 2 <<'RS'
/// # Use
///     let a = 1;
fn a() {}
RS

expect 1 'an indented block after a setext heading' 3 <<'RS'
/// Use
/// ===
///     let a = 1;
fn a() {}
RS

expect 1 'an indented block after a break' 2 <<'RS'
/// ---
///     let a = 1;
fn a() {}
RS

expect 1 'a fence in a block quote' 1 <<'RS'
/// > ```
/// > let a = 1;
/// > ```
fn a() {}
RS

expect 1 'a fence in an inner block comment' 2 <<'RS'
/*! Text.
```
*/
RS

expect 1 'an indented block in a list item' 3 <<'RS'
/// - item
///
///       let a = 1;
fn a() {}
RS

expect 0 'list continuations and wrapped lines' <<'RS'
/// Text that goes on
///     with an indented line.
///
/// - item
///
///     the second paragraph of the item
///     - a nested item
///
///       its second paragraph
///
/// 1. one
///    wrapped
fn a() {
    let text = "```";
}
RS

expect 1 'a fence in a block comment' 3 <<'RS'
    /**
     * Text.
     * ```
     */
    fn a() {}
RS

expect 0 'an indented block comment' <<'RS'
    /**
    Text.
    */
    fn a() {}
RS

expect 1 'an included file' 1 <<'RS'
#![doc = include_str!("../README.md")]
RS

expect 1 'an included file in cfg_attr' 1 <<'RS'
#[cfg_attr(doc, doc = include_str!("a.md"))]
fn a() {}
RS

echo "no doctests tests passed"
