# Spock editor support

Syntax highlighting and `.spock` file support:

- [Neovim](spock.nvim/README.md): file detection, highlighting and buffer-local comments.
- [VS Code](vscode-spock/README.md): a declarative language extension, highlighting,
  comment toggling and bracket pairing.

These are local integrations, not published editor packages. They do not provide a
language server, diagnostics, completion, formatting or a Tree-sitter parser.
Colors come from your editor theme; no theme is required. On main, an editor's external
formatter setting can run `spock fmt -`, which formats stdin to stdout and writes nothing
when the source doesn't parse ([RFD0017](../docs/rfds/RFD0017-source-formatting.md)); these
integrations don't configure it.

## Maintain the syntax

The generator reads keywords and punctuation from `spock_syntax/src/lexer.rs` and model
settings from `spock_types/src/lower.rs`. Both editors use the same classifications.
Edit [scripts/generate.ts](scripts/generate.ts), then regenerate the committed syntax files:

```sh
cd editors
bun install --frozen-lockfile --ignore-scripts
bun run generate
bun run typecheck
bun test
```

Tests use the actual TextMate/Oniguruma tokenizer and a clean, headless Neovim
(`nvim` 0.9+ on PATH). They check keywords, operators, fixed-width literals, nested
comments, false-positive boundaries, file detection and restoring local options.
Missing Neovim is an error, not a skipped test.

Highlighting follows the current repository language; it is not a parser or proof that
an installed checker supports a feature. Read the installed `spock skill` for that.
