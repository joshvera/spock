# Spock for VS Code

Spock for VS Code: syntax highlighting, comments, bracket pairing, and the language server.
Opening `*.spock` selects **Spock**. Your theme supplies the colors.

With Spock 0.14.0 on `PATH`, the extension starts [`spock lsp`](../../docs/rfds/RFD0023-language-server.md)
for Spock files. That is the compiler's front end: syntax and type diagnostics, hover, inlay
types, formatting, document symbols and go to definition. It does not model-check or prove,
and it does not check on each keystroke beyond those authoring answers. Highlighting does not
need the server; the grammar supports Spock's keywords, types, model fields, function
declarations, temporal calls, decimal and fixed-width integers, line comments and nested block
comments, and it does not inherit Rust syntax.

## The language server

`spock.server.path` names the `spock` executable and defaults to `spock` on `PATH`. The
extension runs it as `spock lsp`. **Spock: Restart Language Server** restarts it, and changing
the setting does too.

If the binary is missing, or is a spock from 0.13.0 or earlier with no `lsp` command, the
extension shows an error message naming the setting and starts no server. Highlighting,
comments and bracket pairing keep working.

## Run locally

Build the private package first; none of these commands publishes it:

```sh
cd editors/vscode-spock
bun install --frozen-lockfile --ignore-scripts
bun run build
SPOCK=/path/to/matching/spock bun run test
```

The tests run under Node: they resolve the client's launch config, start the real server
over stdio and exercise diagnostics, a fix, hover and formatting. They do not launch VS Code.
The shared editor tests also exercise the actual TextMate grammar.

Then, from the Spock repository root, open a separate extension-development window:

```sh
code --extensionDevelopmentPath="$PWD/editors/vscode-spock" path/to/model.spock
```

If the file is already open with a different language, use **Change Language Mode →
Spock**.

This extension is not published to the Marketplace. For grammar changes, see the shared
instructions in [editors/README.md](../README.md); the Tree-sitter grammar is
[RFD0022](../../docs/rfds/RFD0022-tree-sitter-and-neovim.md).
