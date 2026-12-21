# RFD0017 - Source formatting

- Feature Name: `source-formatting`
- Status: Draft
- Start Date: 2026-12-07

## Summary

Add `spock fmt`: one comment-preserving formatter for complete Spock source files,
also usable from stdin and from `spock_syntax::format`. Parse before rendering and
verify the rendered token/trivia stream before returning it. The command discovers
the same project-local `./spec` tree as the other suite commands, supports explicit
files/directories, and prepares every selected source before writing any of them.
Keep formatting separate from checking models, proving properties and grading
`expect`. This ships in v0.14.0; v0.13.0
has no `spock fmt`.

## Guide-level explanation

```sh
spock fmt                       # recursively format ./spec
spock fmt spec/ examples/foo.spock
spock fmt --check                # CI: do not write; exit 1 if formatting differs
spock fmt -                      # stdin to stdout, for editor integrations
```

Formatting uses four spaces, LF endings, a final newline for nonempty files and a
100-column target. Declarations and statement blocks are multiline. Consecutive
constants stay on adjacent lines. A variant is one constructor per line. An `if`,
a record and a list stay on one line when they fit; otherwise the arms, fields or
items break together. A broken collection gains a trailing comma. A record update
with fields is always multiline, and a following call stays on the closing
brace. Multi-element model lists always use one entry per line. Short sets, maps,
records, argument lists and choices can remain compact. It preserves literal
spelling, item order and comments. Existing optional commas remain, and multiline
collections may gain a trailing comma. Redundant parentheses around a literal
record receiver are removed when `Self { ... }.probe()` parses; parentheses beside
comments or required by an `if` condition remain. The canonicalization in RFD0019
removes a redundant inner choice wrapper from a bound `any`, with strict scope
and comment exclusions. It does not sort declarations,
rewrite predicates or normalize numeric values.

Missing/empty selections, invalid syntax and I/O errors exit 150. Check mode
exits 0 when every selected file is formatted and 1 when any needs formatting.
Stdin cannot be combined with paths; stdin check mode emits no source and returns
the same 0/1 grading. Type errors and unresolved imports do not prevent formatting:
the formatter parses each file, not the project or its state space.

### Playground

The playground calls the same formatter through `spock_wasm`'s `format(source)`.
Edits format when the editor loses focus; Format and Shift+Alt+F request it explicitly.
Typing and IME composition never trigger formatting. Invalid syntax leaves the buffer
untouched, with feedback only for an explicit request.

Formatting uses a separate, lazily created Worker, sharing the compiled wasm module
but not an instance with the checker. Long checks cannot queue ahead of authoring,
and cancelling a check cannot cancel formatting. A timeout terminates only the
formatting Worker; the next request can restart it. Replies apply only to the exact
buffer revision that requested them. Returning focus to the editor cancels an
automatic edit. Applying formatting preserves scroll and restores focus, provides
one format undo/redo boundary, repaints highlights and saves the draft. Native
textarea history is kept, with an explicit format boundary until the next ordinary
input so WebKit cannot merge formatting with the preceding typing.
Reports remain visible, but stale source locations cannot jump into a changed buffer.
No formatting request sends source off the page or invokes a model check.

## Reference-level explanation

### Source preservation

The syntax parser discards trivia, and its AST folds certain expressions. Therefore
printing the AST alone cannot preserve comments or literal spelling. Use the AST
only to identify structural roles: blocks versus collection braces, generic type
delimiters, unary operators, closure pipes, indexes and declaration boundaries.
Render the original token lexemes, recovering comments from the validated gaps
between lexer spans. Never reconstruct source text from evaluated literal values.

Use the `pretty` document renderer rather than implementing a line-breaking engine.
Allocate documents in its arena so long flat files do not create recursively
dropped chains of reference-counted documents. Block-comment internal text is
verbatim except CRLF normalization; comment lines are not reflowed. Terminal CRs in
line comments normalize with their line endings, including at EOF.

Preserve the interleaving of significant token lexemes and comment text. Preserve
adjacency of consecutive angle tokens and of a minus followed by a fixed-width
literal: the parser distinguishes shifts from spaced angle tokens and
`-128i8` from unary negation of `128i8`. Equal token kinds alone are insufficient.
Re-lex and reparse the result and reject it before any write if these invariants
do not hold. Before layout, RFD0019's narrowly checked canonicalizer may remove
exactly the three tokens of a redundant inner choice wrapper. It verifies the
remaining token/trivia stream and parser-sensitive adjacency and reparses; layout
then preserves that canonicalized source by the same identity guard. Record receiver
parentheses use the same removal guard and must reparse without them. Trailing
commas are added only to AST-marked nonempty collections after rendering; ignoring
only those added comma tokens must recover every original lexeme, comment and
parser-sensitive edge, and the result must parse. Render again after adding commas
so their width is measured too; each round adds only missing trailing commas to
existing collections. In particular, a comma inside a
quantifier block must not make that block look like a collection. Tests
additionally cover idempotence, grammar constructs, semantic equivalence of the
allowed rewrite and the repository's parseable ordinary corpus.

### File ownership and effects

Share path discovery with the CLI, including directory-symlink cycle avoidance.
Format files without models too. Deduplicate selected canonical paths, so overlapping
directory arguments do not cause repeated writes.

First read, parse and render every selected file; an invalid source leaves all
files untouched. Before writing, reject changed read-only files and file symlinks:
check mode may inspect them, but write mode must not silently replace a link or
modify its target. Preserve permission mode bits when atomically replacing a regular file
with a temporary file in the same directory.

Recheck the original bytes immediately before replacement, rejecting already-visible
concurrent edits. This is not a filesystem compare-and-swap: a race remains between
the check and rename. Replacement is atomic per file, not a transaction across the
suite. A later write error may leave earlier files formatted; report the error and
never claim that the complete batch succeeded.

### Editor and CLI scope

The stdin interface is the reusable seam for later editor formatting providers.
Do not install editor commands or alter user settings as part of this command.
Do not run the formatter over the shared repository and commit unrelated whitespace.

RFD0019 separates `any` steps from `exists` predicates and permits
`any x: X { a(x), b(x) }`. Its canonicalization flattens only an unparenthesized,
statement-free bound body's sole inner, unbound choice with at least two arms.
Comments adjacent to a removed token prevent the rewrite. Guards and bindings
are never hoisted; the nested spelling remains legal.

The agreed check/prove suite UX (shared selectors, parallel work, expectations,
traces by default and a quiet reporter) is also separate. Formatting operates on
files, not model verdicts, so it has no model selector or `expect` grading.

## Drawbacks and alternatives

- Preserving lexemes and optional punctuation is conservative: equivalent spellings
  may not converge to one token stream. It avoids changing meaning or discarding
  user material while the language evolves.
- AST-only printing would be simpler, but loses comments, parentheses and the
  distinction between literal and unary fixed-width negation.
- A whitespace-only heuristic cannot reliably distinguish sets, records, blocks,
  generics and shifts. Parsed structural roles keep those choices explicit.
- A full lossless concrete syntax tree would support broader refactoring and editor
  services, but is not required for safe formatting. Trivia recovery is confined to
  lexer-validated gaps; it is not a second general language parser.
- The width is a target, not a guarantee: long identifiers and preserved comment
  lines are not split. Configuration, range formatting, import sorting and language
  rewrites beyond RFD0019's explicit choice canonicalization are outside this slice.

## Tests

Golden layouts cover declarations, bodies, expressions and comments. Property-style
tests format twice and compare the preserved stream across diverse whitespace
variants. Parseable source corpus tests never rewrite repository files. CLI tests
exercise real files: recursive discovery, explicit paths, stdin, check mode,
invalid-batch preflight, permissions, symlinks, overlap, and visible concurrent edits.
Run parser/CLI suites, editor drift tests, native workspace Clippy and wasm Clippy;
the formatter's pure library must remain usable by the wasm dependency graph.
